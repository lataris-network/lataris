// The browser wallet's flows, in order, in one Chromium profile, against real services (setup.ts): the page
// is the one wallet.lataris.com serves, under wallet.caddy's headers (CSP, Trusted Types), with the wallet
// core in a worker over a sealed IndexedDB vault, following the chain through the explorer's wallet service.

import { type BrowserContext, expect, type Page, test } from "@playwright/test";
import { readFileSync } from "node:fs";
import {
  answerCheck,
  balance,
  type Collected,
  collect,
  createWallet,
  explorerCaughtUp,
  fillRestore,
  FOURTH_PASSWORD,
  heading,
  keysAsked,
  loadState,
  mine,
  nav,
  NEW_PASSWORD,
  openContext,
  pay,
  PASSWORD,
  readWords,
  receiveAddress,
  rpc,
  serverRequests,
  setHidden,
  setPasswordAndCreate,
  settled,
  testHooks,
  THIRD_PASSWORD,
  toCheck,
  unlock,
  unlockedChip,
  waitFor,
  WRONG_PASSWORD,
} from "./harness";

const s = loadState();
/** What a restore of this wallet finds: two paid receive addresses, the second one at the index the Receive
 * page handed out after "New address" (index 1 or the next one, as the page decides). */
const RESTORED_TWO = /^Restored 2 addresses, last used index [12]$/;

test.describe.configure({ mode: "serial" });

let context: BrowserContext;
let page: Page;
let got: Collected;
let words: string[] = [];
let addresses: string[] = [];
/** What the wallet holds once the payments of the first tests have settled. */
let held = Number.NaN;
let file = "";

/** A regtest address starts with this (the funder's own, up to the "1"). */
const prefix = /^[a-z]+1/.exec(s.recipient)?.[0] ?? "rlt1";
const addressLike = new RegExp(`\\b${prefix}[a-z0-9]{20,}`);

const READY = "Your wallet is ready.";
const KEEP = "This browser may delete this wallet's data. Your recovery words are the backup.";

test.beforeAll(async ({ browser }) => {
  context = await openContext(browser, s);
  await testHooks(context);
  got = collect(context);
  page = await context.newPage();
});

test.afterAll(async () => {
  await context.close();
});

// A failed test says what the wallet service answered and what the page logged.
test.afterEach(async ({}, info) => {
  if (info.status === info.expectedStatus) return;
  const tail = (a: string[]) => a.slice(-40).join("\n");
  const answers = (await serverRequests(s))
    .filter((q) => q.url.startsWith("/api/"))
    .map((q) => `${q.status} ${q.method} ${q.url} ${q.answer ?? ""}`);
  const keys = await keysAsked(s);
  answers.push(`keys asked in answered /history requests: ${keys.asked} (${keys.distinct} distinct)`);
  await info.attach("service-answers", { body: tail(answers), contentType: "text/plain" });
  await info.attach("console", { body: tail(got.console), contentType: "text/plain" });
  console.log(`wallet service answers (last 40):\n${tail(answers)}\nconsole:\n${tail(got.console)}`);
});

/** Settings → "Remove from this browser", confirmed; lands on the welcome page. */
async function removeFromBrowser() {
  await nav(page, "Settings").click();
  await heading(page, "Settings");
  await page.getByRole("button", { name: "Remove from this browser" }).click();
  await page.getByRole("button", { name: "Yes, remove the wallet" }).click();
  await heading(page, "Set up your wallet");
}

test("create: the words, the check, the password, the keep-data notice, the overview", async () => {
  words = await toCheck(page);
  expect(words).toHaveLength(24);
  // No address exists until the check has passed.
  expect(await page.content()).not.toMatch(addressLike);

  await answerCheck(page, words, { wrong: true });
  await expect(page.getByText("Some words do not match. Check them against your paper.")).toBeVisible();
  await answerCheck(page, words);
  await heading(page, "Set a password");
  await expect(
    page.getByText("The wallet service sees the addresses your wallet asks about. It never sees your words or password."),
  ).toBeVisible();
  expect(await page.content()).not.toMatch(addressLike);

  await setPasswordAndCreate(page, PASSWORD, { keepData: "stay" });
  // Headless Chromium does not keep the data: the notice comes before the overview.
  await heading(page, "Keep a copy of your wallet");
  await expect(page.getByText(KEEP)).toBeVisible();
  await expect(page.getByRole("button", { name: "Download wallet file" })).toBeVisible();
  await page.getByRole("button", { name: "Continue", exact: true }).click();

  await heading(page, "Overview");
  await expect(page.getByText(READY)).toBeVisible();
  await expect.poll(() => balance(page)).toBe(0);
});

test("receive: the address after the check; a payment is pending, then confirmed", async () => {
  addresses.push(await receiveAddress(page));
  expect(addresses[0]).toMatch(addressLike);

  await pay(s, addresses[0] ?? "", "25");
  await explorerCaughtUp(s);
  await nav(page, "Overview").click();
  await heading(page, "Overview");
  // The wallet asks the service every 15 s while the page is visible.
  await expect(page.locator(".pending-line")).toBeVisible({ timeout: 60_000 });
  await expect(page.locator(".pending-line")).toContainText("25");
  await expect.poll(() => balance(page)).toBe(0);

  await mine(s, 1);
  await explorerCaughtUp(s);
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(25);
  await expect(page.locator(".pending-line")).toHaveCount(0);

  // A second address (index 1), paid too: the restore later has two used addresses to find.
  await nav(page, "Receive").click();
  await heading(page, "Receive");
  await page.getByRole("button", { name: "New address", exact: true }).click();
  await expect(page.locator(".payment-link code")).not.toContainText(addresses[0] ?? "-");
  addresses.push(await receiveAddress(page));
  expect(addresses[1]).not.toBe(addresses[0]);
  await pay(s, addresses[1] ?? "", "10");
  await mine(s, 1);
  await explorerCaughtUp(s);
  await nav(page, "Overview").click();
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(35);
});

test("send: pay an address of the node, review, sign; it shows in the activity", async () => {
  await nav(page, "Send").click();
  await heading(page, "Send");
  await page.getByLabel("Pay to").fill(s.recipient);
  await page.getByLabel("Amount (LTR)").fill("5");
  await page.getByRole("button", { name: "Review payment" }).click();
  await heading(page, "Check the payment");
  await expect(page.getByText(s.recipient)).toBeVisible();
  await page.getByRole("button", { name: "Send payment" }).click();
  await heading(page, "Payment sent");

  const pool = await waitFor("the payment in the node's mempool", 30_000, async () => {
    const m = await rpc<string[]>(s.node, "getrawmempool");
    return m.length ? m : undefined;
  });
  expect(pool).toHaveLength(1);

  // The activity of the overview and the history both show it, pending.
  await nav(page, "Overview").click();
  await expect(page.locator(".activity-list").getByRole("link", { name: "Sent" })).toBeVisible();
  await nav(page, "History").click();
  const row = page.getByRole("row").filter({ has: page.getByRole("link", { name: "Sent" }) });
  await expect(row.getByText("Pending")).toBeVisible();
  await expect(row).toContainText("5");

  await mine(s, 1);
  await explorerCaughtUp(s);
  await expect(row.getByText("1 confirmation")).toBeVisible({ timeout: 60_000 });
  // The funder's wallet sees it (the coins reached the node's address).
  await waitFor("the funder to see the payment", 30_000, async () => {
    const b = await rpc<{ confirmed_units: number }>(s.funder, "getbalances");
    return b.confirmed_units > 0 ? true : undefined;
  });
  await nav(page, "Overview").click();
  // 35 minus 5 minus the fee.
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBeLessThan(30);
  await expect.poll(() => balance(page)).toBeGreaterThan(29.99);
  held = await balance(page);
});

test("auto-lock: signing locks after idle time, the vault closes after hidden time", async () => {
  // The fast clock: 5 minutes idle are 5 s, 60 s hidden are 1 s, 15 minutes hidden are 15 s.
  await page.goto("/?fast=60");
  await heading(page, "Unlock your wallet");
  await unlock(page);
  await heading(page, "Overview");
  // Hands off: the worker locks signing by itself; the rail says "Locked".
  await expect(page.getByRole("link", { name: /Locked/ })).toBeVisible({ timeout: 30_000 });
  // Balance and history stay open; sending asks for the password.
  await expect.poll(() => balance(page)).toBe(held);
  await nav(page, "Send").click();
  await page.getByLabel("Pay to").fill(s.recipient);
  await page.getByLabel("Amount (LTR)").fill("1");
  await page.getByRole("button", { name: "Review payment" }).click();
  await heading(page, "Check the payment");
  await expect(page.getByText("Confirm with your password")).toBeVisible();
  await expect(page.getByLabel("Wallet password")).toBeVisible();

  // The rail's link leads to the unlock screen.
  await page.getByRole("link", { name: /Locked/ }).click();
  await heading(page, "Unlock your wallet");

  // Then hidden, on a slower fast clock, so that a slow machine sees the wallet open before it locks: 5 minutes idle
  // are 30 s, 60 s hidden are 6 s, 15 minutes hidden are 90 s. It locks well before the idle time, then closes: the
  // unlock screen.
  await page.goto("/?fast=10");
  await heading(page, "Unlock your wallet");
  await unlock(page);
  await expect(unlockedChip(page)).toBeVisible();
  await setHidden(page, true);
  await expect(page.getByRole("link", { name: /Locked/ })).toBeVisible({ timeout: 20_000 });
  await expect(page.getByRole("heading", { level: 1, name: "Unlock your wallet" })).toBeVisible({ timeout: 120_000 });
  await setHidden(page, false);
  await expect(page.getByRole("link", { name: "Restore with your recovery words" })).toBeVisible();
});

test("unlock: wrong passwords back off with a countdown; the right one unlocks later", async () => {
  const button = page.getByRole("button", { name: "Unlock", exact: true });
  const countdown = page.getByText(/Too many wrong passwords\. Try again in \d+ s\./);
  let tries = 0;
  // Three wrong passwords are free; from the fourth the wallet makes the person wait.
  while (!(await countdown.isVisible()) && tries < 8) {
    tries += 1;
    await page.getByLabel("Wallet password", { exact: true }).fill(WRONG_PASSWORD);
    await button.click();
    await settled(page);
    if (!(await countdown.isVisible())) await expect(page.getByText("That password is not right.")).toBeVisible();
  }
  expect(tries).toBeGreaterThanOrEqual(4);
  await expect(countdown).toBeVisible();
  await expect(button).toBeDisabled();
  await expect(countdown).toBeHidden({ timeout: 90_000 });
  await unlock(page);
  await heading(page, "Overview");
  await expect.poll(() => balance(page)).toBe(held);
});

test("two tabs: \"Use it here\" takes the vault, the first tab shows the other-tab screen", async () => {
  const second = await context.newPage();
  await second.goto("/");
  await heading(second, "This wallet is open in another tab.");
  await second.getByRole("button", { name: "Use it here" }).click();
  // The first tab lost the vault.
  await heading(page, "This wallet is open in another tab.");
  // The second one holds it: sealed, so the password.
  await heading(second, "Unlock your wallet");
  await unlock(second);
  await heading(second, "Overview");
  await expect.poll(() => balance(second)).toBe(held);
  await page.close();
  page = second;
});

/** Put a lease of another tab in the vault's store, as a tab that took the vault would (idb.ts `owner`), and at
 * once (same task, so the worker's renewal cannot come between) submit the auto-lock form: the worker's write. */
async function anotherTabTakesThenSave(p: Page) {
  await p.evaluate(
    () =>
      new Promise<void>((resolve, reject) => {
        const r = indexedDB.open("lataris-wallet");
        r.onerror = () => reject(new Error("idb"));
        r.onsuccess = () => {
          const tx = r.result.transaction("prefs", "readwrite");
          tx.objectStore("prefs").put({ name: "owner", value: { token: "another tab", until: Date.now() + 3_600_000 } });
          tx.oncomplete = () => {
            r.result.close();
            const save = document.querySelector("input[type=number]")?.closest("form")?.querySelector("button[type=submit]");
            if (!(save instanceof HTMLButtonElement)) {
              reject(new Error("no auto-lock form"));
              return;
            }
            save.click();
            resolve();
          };
          tx.onerror = () => reject(new Error("idb"));
        };
      }),
  );
}

/** The auto-lock minutes stored in the vault's store, as the worker wrote them. */
async function storedAutolock(p: Page): Promise<unknown> {
  return p.evaluate(
    () =>
      new Promise<unknown>((resolve, reject) => {
        const r = indexedDB.open("lataris-wallet");
        r.onerror = () => reject(new Error("idb"));
        r.onsuccess = () => {
          const get = r.result.transaction("prefs", "readonly").objectStore("prefs").get("autolock");
          get.onsuccess = () => {
            r.result.close();
            resolve((get.result as { value?: unknown } | undefined)?.value);
          };
        };
      }),
  );
}

test("two tabs without Web Locks: one holds the vault, \"Use it here\" takes it, the other writes nothing more", async ({ browser }) => {
  // Review C, L2: the one-tab guarantee holds without navigator.locks (a lease in IndexedDB), and a worker
  // another tab displaced can write nothing (every write checks the lease in its own transaction).
  const ctx = await openContext(browser, s);
  await testHooks(ctx);
  await ctx.addInitScript(() => {
    Object.defineProperty(Navigator.prototype, "locks", { get: () => undefined, configurable: true });
  });
  try {
    const first = await ctx.newPage();
    const own = await toCheck(first);
    await expect(first.locator(".word-open label")).toHaveCount(3);
    await answerCheck(first, own);
    await heading(first, "Set a password");
    await setPasswordAndCreate(first, PASSWORD);
    const second = await ctx.newPage();
    await second.goto("/");
    await heading(second, "This wallet is open in another tab.");
    await second.getByRole("button", { name: "Use it here" }).click();
    await heading(second, "Unlock your wallet");
    await heading(first, "This wallet is open in another tab.");
    // Back in the first tab; then a third tab takes the vault while the first is about to save a setting.
    await first.getByRole("button", { name: "Use it here" }).click();
    await heading(first, "Unlock your wallet");
    await unlock(first);
    await heading(first, "Overview");
    await heading(second, "This wallet is open in another tab.");
    await nav(first, "Settings").click();
    await heading(first, "Settings");
    await first.getByLabel("Minutes without use before signing locks").fill("9");
    await anotherTabTakesThenSave(first);
    await heading(first, "This wallet is open in another tab.");
    expect(await storedAutolock(first)).not.toBe(9);
  } finally {
    await ctx.close();
  }
});

test("forgot the password: the words with another passphrase never replace (or delete) the wallet", async ({ browser }) => {
  // Review C, L1: the typed words and passphrase are checked against the old wallet before anything changes. Its
  // own profile and wallet, so it runs on its own.
  const ctx = await openContext(browser, s);
  await testHooks(ctx);
  try {
    const p = await ctx.newPage();
    const own = await toCheck(p);
    await expect(p.locator(".word-open label")).toHaveCount(3);
    await answerCheck(p, own);
    await heading(p, "Set a password");
    await setPasswordAndCreate(p, PASSWORD);
    await p.goto("/");
    await heading(p, "Unlock your wallet");
    await p.getByRole("link", { name: "Restore with your recovery words" }).click();
    await heading(p, "Restore your wallet");
    await p.locator("details.advanced summary").click();
    await p.getByLabel("Passphrase (optional)").fill("not this wallet's passphrase");
    await fillRestore(p, own, NEW_PASSWORD);
    await expect(p.getByText("These words and passphrase are not this browser's wallet")).toBeVisible({ timeout: 180_000 });
    await expect(p.getByText(/^Restored/)).toHaveCount(0);
    await p.goto("/");
    await heading(p, "Unlock your wallet");
    await unlock(p, PASSWORD);
    await heading(p, "Overview");
  } finally {
    await ctx.close();
  }
});

test("export the wallet file, remove it from this browser, open the file with its password and a new one", async ({}, info) => {
  await nav(page, "Settings").click();
  await heading(page, "Settings");
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.getByRole("button", { name: "Download", exact: true }).click(),
  ]);
  file = info.outputPath("lataris-wallet.ltw");
  await download.saveAs(file);
  expect(readFileSync(file).length).toBeGreaterThan(100);
  await expect(page.getByText("Wallet file saved.")).toBeVisible();

  await removeFromBrowser();
  await page.getByRole("link", { name: "Open from a wallet file" }).click();
  await heading(page, "Open a wallet file");
  await page.getByLabel("Wallet file", { exact: true }).setInputFiles(file);
  await page.getByLabel("The file's password", { exact: true }).fill(PASSWORD);
  await page.getByLabel("New password for this browser", { exact: true }).fill(NEW_PASSWORD);
  await page.getByLabel("Type it again", { exact: true }).fill(NEW_PASSWORD);
  await page.getByRole("button", { name: "Open the wallet" }).click();
  await expect(page.getByText(RESTORED_TWO)).toBeVisible({ timeout: 180_000 });
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Overview");
  await expect(page.getByText("Your wallet is restored.")).toBeVisible();
  // The balance returns; the new password is the one that unlocks it.
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(held);
});

test("restore from the 24 words: the count of addresses and the last used index", async () => {
  await removeFromBrowser();
  await page.getByRole("link", { name: "Restore from recovery words" }).click();
  await heading(page, "Restore your wallet");
  // Too few words are refused before anything runs.
  await fillRestore(page, words.slice(0, 23), THIRD_PASSWORD);
  await expect(page.getByText("Enter all 24 words. You typed 23.")).toBeVisible();
  await fillRestore(page, words, THIRD_PASSWORD);
  await expect(page.getByText(RESTORED_TWO)).toBeVisible({ timeout: 180_000 });
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Overview");
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(held);
});

test("forgot the password: a restore that fails at step 3 keeps the old wallet; then it replaces it", async () => {
  // Step 3 of the replacing restore fails (the hook): the old password still unlocks.
  await page.goto("/?failat=3");
  await heading(page, "Unlock your wallet");
  await page.getByRole("link", { name: "Restore with your recovery words" }).click();
  await heading(page, "Restore your wallet");
  await expect(page.getByRole("button", { name: "Download this browser's wallet file first" })).toBeVisible();
  await fillRestore(page, words, FOURTH_PASSWORD);
  await expect(page.getByRole("alert").filter({ hasText: /.+/ }).first()).toBeVisible({ timeout: 180_000 });
  await expect(page.getByText(/^Restored/)).toHaveCount(0);
  await page.goto("/");
  await heading(page, "Unlock your wallet");
  await unlock(page, THIRD_PASSWORD);
  await heading(page, "Overview");
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(held);

  // Without the hook the replacement goes through; the new password unlocks, the old one no longer does.
  await page.goto("/");
  await heading(page, "Unlock your wallet");
  await page.getByRole("link", { name: "Restore with your recovery words" }).click();
  await fillRestore(page, words, FOURTH_PASSWORD);
  await expect(page.getByText(RESTORED_TWO)).toBeVisible({ timeout: 180_000 });
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Overview");
  await page.goto("/");
  await heading(page, "Unlock your wallet");
  await unlock(page, THIRD_PASSWORD);
  await expect(page.getByText("That password is not right.")).toBeVisible({ timeout: 60_000 });
  await unlock(page, FOURTH_PASSWORD);
  await heading(page, "Overview");
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(held);
});

test("persist refused: the keep-data notice comes before any receive address; inputs and the words panel are guarded", async ({ browser }) => {
  const ctx = await openContext(browser, s, { permissions: ["clipboard-read", "clipboard-write"] });
  await testHooks(ctx);
  await ctx.addInitScript(() => {
    // The browser says no to keeping the data, whatever it would answer by itself.
    Object.defineProperty(navigator.storage, "persist", { value: () => Promise.resolve(false), configurable: true });
    Object.defineProperty(navigator.storage, "persisted", { value: () => Promise.resolve(false), configurable: true });
  });
  const p = await ctx.newPage();
  try {
    // Restore's fields: no name, no autofill, no capitalising, no spelling help, the managers' opt-outs.
    await p.goto("/restore");
    await heading(p, "Restore your wallet");
    await p.locator("details.advanced summary").click();
    for (const field of [p.getByLabel("Recovery words", { exact: true }), p.getByLabel("Passphrase (optional)")]) {
      await expectGuarded(field);
    }

    await p.goto("/");
    await p.getByRole("link", { name: "Create a wallet" }).click();
    const list = await readWords(p);
    // Copy and cut on the words panel are blocked.
    const blocked = await p.getByRole("list", { name: "Recovery words, in order" }).evaluate((el) =>
      (["copy", "cut"] as const).map((type) => {
        const ev = new ClipboardEvent(type, { bubbles: true, cancelable: true });
        el.dispatchEvent(ev);
        return ev.defaultPrevented;
      }),
    );
    expect(blocked).toEqual([true, true]);
    await p.getByRole("list", { name: "Recovery words, in order" }).evaluate((el) => {
      const r = document.createRange();
      r.selectNodeContents(el);
      const sel = window.getSelection();
      sel?.removeAllRanges();
      sel?.addRange(r);
    });
    await p.keyboard.press("Control+C");
    await p.keyboard.press("Control+X");
    const clip = await p.evaluate(() => navigator.clipboard.readText().catch(() => ""));
    expect(clip.toLowerCase()).not.toContain((list[0] ?? "-") + " " + (list[1] ?? "-"));

    await p.getByLabel("I have written down all 24 words, in order.").check();
    await p.getByRole("button", { name: "Continue", exact: true }).click();
    await heading(p, "Check your recovery words");
    const inputs = p.locator(".word-open input");
    await expect(inputs).toHaveCount(3);
    for (let i = 0; i < 3; i++) await expectGuarded(inputs.nth(i));
    await answerCheck(p, list);
    await heading(p, "Set a password");
    await p.locator("details.advanced summary").click();
    await expectGuarded(p.getByLabel("Passphrase (optional)"));

    // The notice, before anything else, and no address anywhere on it.
    await setPasswordAndCreate(p, PASSWORD, { keepData: "stay" });
    await heading(p, "Keep a copy of your wallet");
    await expect(p.getByText(KEEP)).toBeVisible();
    expect(await p.content()).not.toMatch(addressLike);

    // Not answered: after a reload and the password, the Receive page starts with the notice, not an address.
    await p.goto("/receive");
    await heading(p, "Unlock your wallet");
    await unlock(p);
    await expect(p.getByRole("heading", { level: 1 })).toBeVisible();
    await nav(p, "Receive").click();
    await heading(p, "Keep a copy of your wallet");
    expect(await p.content()).not.toMatch(addressLike);
    await p.getByRole("button", { name: "Continue", exact: true }).click();
    await heading(p, "Receive");
    await expect(p.locator(".payment-link code")).toBeVisible();
    // Settings says the data may be deleted.
    await nav(p, "Settings").click();
    await expect(p.getByText("May be deleted")).toBeVisible();
  } finally {
    await ctx.close();
  }
});

/** A field that no browser or manager stores, fills or corrects: the attributes of the design (§9), no name. They are
 * the kit's `secretInput` (apps/ui-kit/src/secret-input.ts), whose `autocapitalize` is the standard word `none`
 * (`off` is its older spelling, which browsers read the same). */
async function expectGuarded(field: ReturnType<Page["locator"]>) {
  await expect(field).toHaveAttribute("autocomplete", "off");
  await expect(field).toHaveAttribute("autocapitalize", "none");
  await expect(field).toHaveAttribute("autocorrect", "off");
  await expect(field).toHaveAttribute("spellcheck", "false");
  await expect(field).toHaveAttribute("data-1p-ignore", /.*/);
  await expect(field).toHaveAttribute("data-lpignore", /.*/);
  expect(await field.getAttribute("name")).toBeNull();
}

test("the page broke no rule of its own policy: no CSP violation, no page error", async () => {
  expect(got.violations).toEqual([]);
  expect(got.errors).toEqual([]);
});
