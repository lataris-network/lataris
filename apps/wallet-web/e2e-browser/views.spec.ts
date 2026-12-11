// Every screen of the browser wallet at 390 and 1440 px, light and dark: axe (WCAG 2.2 A/AA) finds nothing, nothing
// is wider than the viewport, and a screenshot of each goes to SHOTS_DIR/<screen>-<width>-<scheme>.png. One wallet
// is walked through its states (none, created, funded, a second tab, closed); each screen is read in the four
// combinations where it stands.

import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, expect, type Page, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import path from "node:path";
import {
  answerCheck,
  balance,
  explorerCaughtUp,
  heading,
  loadState,
  mine,
  nav,
  openContext,
  pay,
  PASSWORD,
  readWords,
  receiveAddress,
  SHOTS_DIR,
  setPasswordAndCreate,
  testHooks,
} from "./harness";

const s = loadState();
test.describe.configure({ mode: "serial" });

const COMBOS = [
  { width: 390, height: 844, scheme: "light" },
  { width: 390, height: 844, scheme: "dark" },
  { width: 1440, height: 900, scheme: "light" },
  { width: 1440, height: 900, scheme: "dark" },
] as const;

let context: BrowserContext;
let page: Page;
let words: string[] = [];

test.beforeAll(async ({ browser }) => {
  mkdirSync(SHOTS_DIR, { recursive: true });
  context = await openContext(browser, s);
  await testHooks(context);
  page = await context.newPage();
});

test.afterAll(async () => {
  await context.close();
});

/** The screen in the four combinations: axe, overflow and a screenshot each; every problem is reported at once. */
async function screen(p: Page, name: string) {
  const problems: string[] = [];
  for (const c of COMBOS) {
    const at = `${name} ${c.width} ${c.scheme}`;
    await p.setViewportSize({ width: c.width, height: c.height });
    await p.emulateMedia({ colorScheme: c.scheme });
    await p.waitForTimeout(350);
    const results = await new AxeBuilder({ page: p })
      .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
      .analyze();
    for (const v of results.violations) {
      problems.push(`${at}: axe ${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`);
    }
    const overflow = await p.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    if (overflow > 1) problems.push(`${at}: ${overflow}px wider than the viewport`);
    await p.screenshot({ path: path.join(SHOTS_DIR, `${name}-${c.width}-${c.scheme}.png`), fullPage: true });
  }
  expect(problems).toEqual([]);
}

test("welcome", async () => {
  await page.goto("/");
  await heading(page, "Set up your wallet");
  await screen(page, "welcome");
});

test("restore and open a wallet file, before any wallet", async () => {
  await page.getByRole("link", { name: "Restore from recovery words" }).click();
  await heading(page, "Restore your wallet");
  await screen(page, "restore");
  await page.goto("/");
  await page.getByRole("link", { name: "Open from a wallet file" }).click();
  await heading(page, "Open a wallet file");
  await screen(page, "open-file");
});

test("words closed, words, check, password", async () => {
  await page.goto("/");
  await page.getByRole("link", { name: "Create a wallet" }).click();
  await heading(page, "Write down your recovery words");
  await screen(page, "words-closed");
  words = await readWords(page);
  await screen(page, "words");
  await page.getByLabel("I have written down all 24 words, in order.").check();
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Check your recovery words");
  await screen(page, "check");
  await answerCheck(page, words);
  await heading(page, "Set a password");
  await screen(page, "password");
});

test("keep-data, then the empty overview and settings", async () => {
  await setPasswordAndCreate(page, PASSWORD, { keepData: "stay" });
  await heading(page, "Keep a copy of your wallet");
  await screen(page, "keep-data");
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Overview");
  await expect(page.getByText("Your wallet is ready.")).toBeVisible();
  await screen(page, "dashboard-empty");
  await nav(page, "Settings").click();
  await heading(page, "Settings");
  await screen(page, "settings");
});

test("the funded overview", async () => {
  const address = await receiveAddress(page);
  await pay(s, address, "12");
  await mine(s, 1);
  await explorerCaughtUp(s);
  await nav(page, "Overview").click();
  await expect.poll(() => balance(page), { timeout: 60_000 }).toBe(12);
  await expect(page.locator(".activity-list")).toBeVisible();
  await screen(page, "dashboard-funded");
});

test("the other-tab screen", async () => {
  const second = await context.newPage();
  try {
    await second.goto("/");
    await heading(second, "This wallet is open in another tab.");
    await screen(second, "other-tab");
  } finally {
    await second.close();
  }
});

test("unlock, and the restore a forgotten password leads to", async () => {
  // A load with the fast clock; a plain reload would also leave the vault sealed.
  await page.goto("/?fast=60");
  await heading(page, "Unlock your wallet");
  await screen(page, "unlock");
  await page.getByRole("link", { name: "Restore with your recovery words" }).click();
  await heading(page, "Restore your wallet");
  await expect(page.getByRole("button", { name: "Download this browser's wallet file first" })).toBeVisible();
  await screen(page, "restore-replace");
});
