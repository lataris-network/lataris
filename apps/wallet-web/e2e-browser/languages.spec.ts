// The browser wallet in every language, and its language offer. One wallet is created (in English) and read in each of
// the 13 languages: lang and dir on the document, a heading in that language, no catalogue key shown, nothing wider
// than the screen (390 and 1440 px), axe on the settings page; Arabic and Japanese screenshots go to SHOTS_DIR. The
// offer: a German browser is offered German once, its name opens it and is remembered; × keeps English and the
// offer never returns; an English browser is asked the region hint and offered that country's language.

import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, expect, type Page, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { createWallet, loadState, newVisitor, openContext, PASSWORD, SHOTS_DIR } from "./harness";

const s = loadState();
const LANGS = ["en", "es", "pt-BR", "fr", "de", "zh-CN", "ja", "it", "tr", "ko", "ru", "ar", "sq"] as const;
const KEY_SHOWN = /(^|\s)[a-z]+\.[a-z0-9]+_[a-z0-9_]+(\s|$)/;
const SCREENS: [string, string][] = [
  ["/", "overview"],
  ["/send", "send"],
  ["/history", "history"],
  ["/settings", "settings"],
  ["/recovery-card", "recovery"],
];
const OFFER = "[data-language-offer]";

async function noOverflow(page: Page) {
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(wide, "nothing wider than the screen").toBeLessThanOrEqual(0);
}

test.describe("every language, one wallet", () => {
  test.describe.configure({ mode: "serial" });
  let context: BrowserContext;
  let page: Page;

  test.beforeAll(async ({ browser }) => {
    context = await openContext(browser, s, { locale: "en-US", viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    await createWallet(page);
    mkdirSync(SHOTS_DIR, { recursive: true });
  });
  test.afterAll(async () => context.close());

  async function open(lang: string) {
    await page.evaluate((l) => localStorage.setItem("ltr-locale", l), lang);
    await page.goto("/");
    // The unlock screen (its words are the language's own): the password field is the only input in the page.
    const field = page.locator("main input");
    await expect(field.or(page.locator('header a[href="/send"]'))).toBeVisible({ timeout: 90_000 });
    if (await field.count()) {
      await field.first().fill(PASSWORD);
      await field.first().press("Enter");
    }
    await expect(page.locator('header a[href="/send"]')).toBeVisible({ timeout: 90_000 });
  }

  /** Go to another screen without a reload (a reload would lock the vault again): the router listens to popstate. */
  async function spa(path: string) {
    await page.evaluate((p) => {
      history.pushState({}, "", p);
      dispatchEvent(new PopStateEvent("popstate"));
    }, path);
    await expect(page.locator("main")).toBeVisible();
  }

  for (const lang of LANGS) {
    test(`${lang}: the screens say so in their own language, fit 390 and 1440 px`, async () => {
      await open(lang);
      await expect(page.locator("html")).toHaveAttribute("lang", lang);
      await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
      let overview = "";
      for (const [path, name] of SCREENS) {
        for (const width of [1440, 390]) {
          await page.setViewportSize({ width, height: 900 });
          await spa(path);
          await expect.poll(() => page.evaluate(() => location.pathname)).toBe(path);
          const h1 = (await page.getByRole("heading", { level: 1 }).first().innerText()).trim();
          if (name === "recovery") {
            // The restore test needs a wallet service of one's own: no word of it here, nor a way to its setting.
            await expect(page.locator("main .recovery-card")).toBeVisible();
            await expect(page.locator('main a[href="/settings"]')).toHaveCount(0);
          }
          expect(h1.length, `${lang}${path} heading`).toBeGreaterThan(0);
          if (path === "/" && width === 1440) overview = h1;
          expect(KEY_SHOWN.test(await page.locator("body").innerText()), `${lang}${path}: a catalogue key is shown`).toBe(false);
          await noOverflow(page);
          if (lang === "ar" || lang === "ja") await page.screenshot({ path: `${SHOTS_DIR}/lang-${lang}-${name}-${width}.png`, fullPage: true });
        }
      }
      if (lang !== "en") expect(overview, `${lang} overview heading`).not.toBe("Overview");
      await page.setViewportSize({ width: 1440, height: 900 });
      await spa("/settings");
      await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
      const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"]).analyze();
      expect(results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`)).toEqual([]);
    });
  }
});

test.describe("the language offer on the browser wallet: a German browser", () => {
  test.use({ locale: "de-DE" });

  test("offers German in one line; its name opens German and is remembered", async ({ browser }) => {
    await newVisitor(s);
    const context = await browser.newContext({ baseURL: s.origin, locale: "de-DE" });
    const page = await context.newPage();
    let regionAsked = 0;
    await page.route("**/api/region", (route) => {
      regionAsked++;
      return route.abort();
    });
    await page.goto("/");
    const bar = page.locator(OFFER);
    await expect(bar).toBeVisible();
    await expect(page.locator("html")).toHaveAttribute("lang", "en");
    await bar.getByRole("button", { name: "Deutsch" }).click();
    await expect(page.locator("html")).toHaveAttribute("lang", "de");
    expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("de");
    await expect(page.locator(OFFER)).toHaveCount(0);
    expect(regionAsked, "the browser named German: no region hint is asked").toBe(0);
    await context.close();
  });

  test("× keeps English, remembers it, and the offer never returns", async ({ browser }) => {
    await newVisitor(s);
    const context = await browser.newContext({ baseURL: s.origin, locale: "de-DE" });
    const page = await context.newPage();
    await page.goto("/");
    const bar = page.locator(OFFER);
    await expect(bar).toBeVisible();
    await bar.locator("button").last().click();
    await expect(bar).toHaveCount(0);
    expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("en");
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", "en");
    await expect(page.locator(OFFER)).toHaveCount(0);
    await context.close();
  });
});

test.describe("the language offer on the browser wallet: an English browser", () => {
  test("asks the region hint once and offers the language of the country", async ({ browser }) => {
    await newVisitor(s);
    const context = await browser.newContext({ baseURL: s.origin, locale: "en-US" });
    const page = await context.newPage();
    let asked = 0;
    await page.route("**/api/region", (route) => {
      asked++;
      return route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ country: "KW" }) });
    });
    await page.goto("/");
    const bar = page.locator(OFFER);
    await expect(bar).toBeVisible();
    await expect(bar.getByRole("button", { name: "العربية" })).toBeVisible();
    expect(asked).toBe(1);
    await bar.getByRole("button", { name: "العربية" }).click();
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("ar");
    await page.reload();
    await expect(page.locator(OFFER)).toHaveCount(0);
    await context.close();
  });

  test("a visitor who chose English is never asked or offered anything", async ({ browser }) => {
    await newVisitor(s);
    const context = await browser.newContext({ baseURL: s.origin, locale: "en-US" });
    const page = await context.newPage();
    await page.addInitScript(() => localStorage.setItem("ltr-locale", "en"));
    let asked = 0;
    await page.route("**/api/region", (route) => {
      asked++;
      return route.abort();
    });
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect(page.locator(OFFER)).toHaveCount(0);
    expect(asked).toBe(0);
    await context.close();
  });
});
