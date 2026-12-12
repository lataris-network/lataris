// The wallet in every language: the signed-in screens in each of the 13 languages show text of that language (no
// catalogue key, the right <html lang dir>), fit the screen, pass axe on a sample, and the language menu in
// Settings and in the header changes the language and is remembered. Arabic reads right to left with addresses
// and amounts left to right; Arabic and Japanese screenshots go to LTR_E2E_SHOTS when it is set.

import { expect, type Page, test } from "@playwright/test";
import { accessible, fitsWidth, guardContext, loadState, loginLink } from "./harness";

const s = loadState();
test.use({ baseURL: s.alice.origin });
test.beforeEach(({ context }) => guardContext(context));

const LANGS = ["en", "es", "pt-BR", "fr", "de", "zh-CN", "ja", "it", "tr", "ko", "ru", "ar", "sq"] as const;
/** A catalogue key shown as text: a dotted lowercase word chain with an underscore, as `settings.change_password`. */
const KEY_SHOWN = /(^|\s)[a-z]+\.[a-z0-9]+_[a-z0-9_]+(\s|$)/;
const PAGES: [string, string][] = [
  ["/", "overview"],
  ["/send", "send"],
  ["/receive", "receive"],
  ["/history", "history"],
  ["/settings", "settings"],
  ["/swap", "swap"],
  ["/recovery-card", "recovery"],
  ["/unlock", "unlock"],
];

async function enter(page: Page, lang: string) {
  await page.addInitScript((l) => { if (localStorage.getItem("ltr-locale") === null) localStorage.setItem("ltr-locale", l); }, lang);
  await page.goto(await loginLink(s.alice));
  await expect(page.locator("main")).toBeVisible();
  // Signed in to the wallet the flows left behind: its navigation is there (the welcome page has none).
  await expect(page.locator('header a[href="/send"]')).toBeVisible();
  await page.waitForLoadState("networkidle");
}

for (const lang of LANGS) {
  test(`${lang}: every screen shows its own language, fits, and the document says so`, async ({ page }) => {
    await enter(page, lang);
    const english: Record<string, string> = {};
    await expect(page.locator("html")).toHaveAttribute("lang", lang);
    await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
    for (const [path, name] of PAGES) {
      await page.goto(path);
      await page.waitForLoadState("networkidle");
      const h1 = (await page.getByRole("heading", { level: 1 }).first().innerText()).trim();
      expect(h1.length, `${lang}${path} has a heading`).toBeGreaterThan(0);
      english[path] = h1;
      const text = await page.locator("body").innerText();
      expect(KEY_SHOWN.test(text), `${lang}${path}: a catalogue key is shown`).toBe(false);
      await fitsWidth(page);
      if (lang === "ar" || lang === "ja") {
        if (process.env.LTR_E2E_SHOTS) {
          const w = page.viewportSize()?.width ?? 0;
          await page.screenshot({ path: `${process.env.LTR_E2E_SHOTS}/wallet-${lang}-${name}-${w}.png`, fullPage: true });
        }
        // Addresses, hashes and commands stay left to right inside Arabic text.
        const rtlCode = await page.$$eval("code, pre, .hash, .mono, .num", (els) => els.filter((e) => getComputedStyle(e).direction !== "ltr").length);
        expect(lang === "ar" ? rtlCode : 0, `${lang}${path}: code and hashes left to right`).toBe(0);
      }
    }
    if (lang !== "en") {
      // The overview's heading is not English.
      expect(english["/"], `${lang} overview heading`).not.toBe("Overview");
    }
    await page.goto("/settings");
    await accessible(page);
  });
}

test("the language menu in Settings and in the header changes the language, and the choice is remembered", async ({ page }) => {
  await enter(page, "en");
  await page.goto("/settings");
  const header = page.locator("header .header-language select");
  await expect(header).toBeVisible();
  const inPage = page.locator("main").getByLabel("Language");
  await expect(inPage).toBeVisible();
  await inPage.selectOption("de");
  await expect(page.locator("html")).toHaveAttribute("lang", "de");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Einstellungen");
  expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("de");
  await page.reload();
  await expect(page.locator("html")).toHaveAttribute("lang", "de");
  await page.locator("header .header-language select").selectOption("ar");
  await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
  await page.locator("header .header-language select").selectOption("en");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Settings");
});
