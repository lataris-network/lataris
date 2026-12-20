// The explorer in every language: each route renders in the page's language and direction, shows no raw
// catalogue key, fits a phone; Arabic and Japanese are photographed at 390 and 1440 px (test-results/languages)
// and checked with axe. The API is answered from fixtures (fixtures.ts).
import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { CATALOGUES } from "../src/i18n";
import { textsFor } from "../src/i18n/text";
import { ADDRESS, HASH, mockApi, TXID } from "./fixtures";

const SHOTS = "test-results/languages";
mkdirSync(SHOTS, { recursive: true });

const ROUTES: [string, string][] = [
  ["home", "/"],
  ["blocks", "/blocks"],
  ["block", `/block/${HASH}`],
  ["tx", `/tx/${TXID}`],
  ["address", `/address/${ADDRESS}`],
  ["mempool", "/mempool"],
  ["insights", "/insights"],
  ["supply", "/supply"],
  ["mining", "/mining"],
  ["network", "/network"],
  ["outputs", "/outputs"],
  ["verify", "/verify-file"],
  ["api", "/api-docs"],
  ["missing", "/no-such-page"],
];

// A raw key looks like "nav.overview" or "what.block.loading".
const RAW = /\b(?:shell|nav|search|live|offline|stopped|announce|dock|table|error|col|home|strip|blocks|pager|block|work|tx|address|mempool|notfound|what|chart|qr|csv|insights|mining|network|outputs|supply|api|unit|ord|type|range|span|lede|verify)\.[a-z0-9_]+(?:\.[a-z0-9_]+)*\b/;

// A page error is a failure with its message, not a heading that never comes.
const PAGE_ERRORS = new WeakMap<Page, string[]>();
test.beforeEach(({ page }) => {
  const errors: string[] = [];
  PAGE_ERRORS.set(page, errors);
  page.on("pageerror", (e) => errors.push(e.message));
});
test.afterEach(({ page }) => {
  expect(PAGE_ERRORS.get(page) ?? [], "page errors").toEqual([]);
});

// vite preview proxies every path that starts with /api (its dev proxy), /api-docs included, so the API page is
// opened through the app's own link, as a reader does.
async function open(page: Page, path: string) {
  if (path !== "/api-docs") return page.goto(path);
  await page.goto("/");
  await page.locator('a[href="/api-docs"]').click();
}

async function noRawKeys(page: Page, where: string) {
  const text = await page.locator("body").innerText();
  expect(text.match(RAW)?.[0], `raw key on ${where}`).toBeUndefined();
}

async function fits(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
}

for (const locale of LOCALES) {
  test.describe(`in ${locale}`, () => {
    test.use({ locale, viewport: { width: 390, height: 844 } });

    test("every route renders in the page's language and direction", async ({ page }) => {
      await mockApi(page);
      const x = textsFor(locale);
      for (const [name, path] of ROUTES) {
        await open(page, path);
        await expect(page.locator("h1").first(), `${name} heading`).toBeVisible();
        await expect(page.locator("html")).toHaveAttribute("lang", locale);
        await expect(page.locator("html")).toHaveAttribute("dir", LOCALE_INFO[locale].dir);
        await expect(page.locator(".skeleton, .loading")).toHaveCount(0, { timeout: 15_000 });
        await noRawKeys(page, `${locale} ${name}`);
        await fits(page);
        await expect(page).toHaveTitle(new RegExp("Lataris"));
      }
      // The navigation is in the language.
      await page.goto("/");
      await expect(page.getByRole("navigation", { name: x.t("nav.label") })).toBeVisible();
      expect(x.t("nav.blocks")).toBe(CATALOGUES[locale]?.["nav.blocks"]);
    });
  });
}

for (const locale of ["ar", "ja"] as const) {
  for (const [width, height] of [[390, 844], [1440, 900]] as const) {
    test.describe(`${locale} at ${width}`, () => {
      test.use({ locale, viewport: { width, height } });
      test("screenshots and axe", async ({ page }) => {
        await mockApi(page);
        for (const [name, path] of ROUTES.filter(([n]) => ["home", "block", "tx", "mining", "supply", "api"].includes(n))) {
          await open(page, path);
          await expect(page.locator("h1").first(), `${locale} ${width} ${name} heading (${(await page.locator("main").innerText().catch(() => "no main")).slice(0, 160)})`).toBeVisible();
          await page.waitForTimeout(600);
          await fits(page);
          if (["home", "tx", "mining"].includes(name)) {
            const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"]).analyze();
            expect(results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`), `axe ${locale} ${name}`).toEqual([]);
          }
          await page.screenshot({ path: `${SHOTS}/explorer-${locale}-${width}-${name}.png`, fullPage: true });
        }
        // Addresses, hashes and ids stay left to right inside the page.
        await page.goto(`/tx/${TXID}`);
        await expect(page.locator(".hash code").first()).toHaveCSS("direction", "ltr");
      });
    });
  }
}

test.describe("the language menu", () => {
  test.use({ locale: "en", viewport: { width: 1280, height: 800 } });
  test("switches the page and remembers the choice", async ({ page }) => {
    await mockApi(page);
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Overview");
    await page.getByRole("combobox", { name: "Language" }).selectOption("de");
    await expect(page.locator("html")).toHaveAttribute("lang", "de");
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(CATALOGUES.de?.["nav.overview"] ?? "?");
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", "de");
  });
});
