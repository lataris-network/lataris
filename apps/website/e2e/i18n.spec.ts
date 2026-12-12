// The site in thirteen languages: every page in every language is served as its own file with the right
// `lang` and `dir`, its alternates and its words; the language offer and the language menu work as
// OPALEVI's rules say; Arabic reads right to left; a sample of every language passes axe.
import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { expectGuarded, guardContext } from "./aria-guard";
import { LOCALE_INFO, LOCALES, type Locale } from "@ltr/ui-kit";
import { MESSAGES } from "@ltr/ui-kit";
import { CATALOGUES } from "../src/i18n/catalogues";
import { localePath } from "../src/i18n/paths";
import { ROUTES, routeText } from "../src/routes";
import { VISITORS, visitAs } from "./visitor";

test.use({ baseURL: process.env.LTR_SITE_URL });
test.beforeEach(({ context }) => guardContext(context));

/** The matrix runs once, on the desktop project; the others run the flows. */
const matrix = (testInfo: { project: { name: string } }) => testInfo.project.name !== "desktop";

async function accessible(page: Page) {
  await expectGuarded(page);
  // The page's h1 first: a screen still being drawn after a navigation would be checked without it (axe's
  // page-has-heading-one). The rule stays as it is: a page that never shows an h1 fails here instead.
  await expect(page.getByRole("heading", { level: 1 }).first(), "the page shows its h1 before axe checks it").toBeAttached();
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`)).toEqual([]);
}

async function fitsWidth(page: Page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
}

const KEY_LIKE = /(^|\s)([a-z][A-Za-z0-9-]*(\.[A-Za-z0-9_-]+){1,3})(?=\s|$)/g;
/** A catalogue key shown as text (not a host name or a file name: only the site's own keys count). */
const shownKeys = (text: string) => [...text.matchAll(KEY_LIKE)].map((m) => m[2] ?? "").filter((k) => k in CATALOGUES.en);
const OG_LOCALE_COUNT = LOCALES.length;

test.describe("every page in every language", () => {
  test.beforeEach(async ({ page: _page }, testInfo) => {
    test.skip(matrix(testInfo), "runs on the desktop project");
  });
  for (const locale of LOCALES) {
    for (const r of ROUTES) {
      const url = localePath(locale, r.path);
      test(`${url}: file, lang, dir, alternates, words, no key`, async ({ page }) => {
        const words = routeText(r.path, CATALOGUES[locale]);
        const res = await page.request.get(url);
        expect(res.status()).toBe(200);
        const html = await res.text();
        expect(html).toContain(`<html lang="${locale}" dir="${LOCALE_INFO[locale].dir}">`);
        expect(html.match(/<link rel="alternate" hreflang="[^"]+"/g)?.length).toBe(OG_LOCALE_COUNT + 1);
        expect(html).toContain('hreflang="x-default" href="https://lataris.com/' + (r.path === "/" ? "" : r.path.slice(1)) + '"');
        expect(html).toContain(`<link rel="canonical" href="https://lataris.com/${url === "/" ? "" : url.slice(1)}" />`);
        expect(html).toMatch(/<meta property="og:locale" content="[a-z]{2}_[A-Z]{2}" \/>/);

        await page.goto(url);
        await expect(page.locator("html")).toHaveAttribute("lang", locale);
        await expect(page.locator("html")).toHaveAttribute("dir", LOCALE_INFO[locale].dir);
        await expect(page.getByRole("heading", { level: 1 })).toHaveText(words.h1);
        await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
        await expect(page).toHaveTitle(`${words.title} · Lataris`);
        const text = await page.locator("body").innerText();
        expect(shownKeys(text), "a catalogue key is shown").toEqual([]);
        expect(text, "a placeholder is shown").not.toMatch(/\{[a-zA-Z]+\}/);
        // Links stay in the language of the page.
        const hrefs = await page.$$eval("header a[href], footer a[href], main a[href]", (as) => as.map((a) => (a as HTMLAnchorElement).getAttribute("href") ?? ""));
        for (const h of hrefs.filter((h) => h.startsWith("/"))) {
          if (locale === "en") expect(h, h).not.toMatch(/^\/(es|pt-BR|fr|de|zh-CN|ja|it|tr|ko|ru|ar|sq)(\/|$)/);
          else expect(h, h).toMatch(new RegExp(`^/${locale}(/|#|$)`));
        }
      });
    }
    test(`${locale}: the not-found page is in the language of the address`, async ({ page }) => {
      const url = localePath(locale, "/no-such-page");
      const res = await page.goto(url);
      expect(res?.status()).toBe(404);
      await expect(page.locator("html")).toHaveAttribute("lang", locale);
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(CATALOGUES[locale]["route.notfound.h1"] ?? "?");
    });
  }
});

test("the sitemap lists every page in every language, each with its alternates", async ({ page }, testInfo) => {
  test.skip(matrix(testInfo));
  const xml = await (await page.request.get("/sitemap.xml")).text();
  const locs = [...xml.matchAll(/<loc>([^<]+)<\/loc>/g)].map((m) => m[1]);
  expect(locs).toHaveLength(ROUTES.length * LOCALES.length);
  for (const l of LOCALES) for (const r of ROUTES) expect(locs).toContain(`https://lataris.com${localePath(l, r.path)}`.replace(/\/$/, r.path === "/" && l === "en" ? "/" : ""));
  expect(xml).toContain('hreflang="x-default"');
  expect(xml.match(/<xhtml:link /g)?.length).toBe(ROUTES.length * LOCALES.length * (LOCALES.length + 1));
});

const OFFER = '[data-language-offer]';

test.describe("the language offer: a German browser", () => {
  test.use({ locale: "de-DE" });

  test("offers German in one line, with its own name and a close; its name opens the German page and is remembered", async ({ page }) => {
    let regionAsked = 0;
    await page.route("https://explorer.lataris.com/api/region", (route) => {
      regionAsked++;
      return route.fulfill({ status: 200, contentType: "application/json", headers: { "access-control-allow-origin": "*" }, body: '{"country":"US"}' });
    });
    await page.goto("/why");
    const bar = page.locator(OFFER);
    await expect(bar).toBeVisible();
    await expect(bar).toHaveAttribute("lang", "de");
    await expect(bar).toHaveAttribute("dir", "ltr");
    await expect(bar.getByRole("button")).toHaveCount(2);
    await expect(bar.getByRole("button", { name: "Deutsch" })).toBeVisible();
    // A link is never rewritten for the reader: the page's links stay English.
    const hrefs = await page.$$eval("main a[href^='/'], header a[href^='/']", (as) => as.map((a) => a.getAttribute("href")));
    expect(hrefs.filter((h) => /^\/de(\/|$)/.test(h ?? ""))).toEqual([]);
    // The browser named German: the region hint is not asked.
    expect(regionAsked).toBe(0);
    await bar.getByRole("button", { name: "Deutsch" }).click();
    await page.waitForURL("**/de/why");
    await expect(page.locator("html")).toHaveAttribute("lang", "de");
    expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("de");
    await expect(page.locator(OFFER)).toHaveCount(0);
    // The choice is remembered: the English address of any page opens the German one.
    await page.goto("/faq");
    await page.waitForURL("**/de/faq");
  });

  test("× keeps English, remembers it, and the offer never returns", async ({ page }) => {
    await page.goto("/");
    const bar = page.locator(OFFER);
    await expect(bar).toBeVisible();
    await bar.getByRole("button", { name: MESSAGES.de["offer.close"] }).click();
    await expect(bar).toHaveCount(0);
    expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("en");
    await page.reload();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(routeText("/", CATALOGUES.en).h1);
    await expect(page.locator(OFFER)).toHaveCount(0);
    expect(page.url()).not.toContain("/de");
  });

  test("a visitor already on the German page is offered nothing", async ({ page }) => {
    await page.goto("/de/why");
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect(page.locator(OFFER)).toHaveCount(0);
  });
});

test.describe("the language offer: an English browser", () => {
  test.use({ locale: "en-US" });
  const region = (page: Page, country: string | null, counter: { n: number }) =>
    page.route("https://explorer.lataris.com/api/region", (route) => {
      counter.n++;
      if (country === null) return route.abort();
      return route.fulfill({ status: 200, contentType: "application/json", headers: { "access-control-allow-origin": "*" }, body: JSON.stringify({ country }) });
    });

  test("asks the region hint, and offers the language of the country", async ({ page }) => {
    const asked = { n: 0 };
    await region(page, "KW", asked);
    await page.goto("/");
    const bar = page.locator(OFFER);
    await expect(bar).toBeVisible();
    await expect(bar).toHaveAttribute("lang", "ar");
    await expect(bar).toHaveAttribute("dir", "rtl");
    await expect(bar.getByRole("button", { name: "العربية" })).toBeVisible();
    expect(asked.n).toBe(1);
    await bar.getByRole("button", { name: "العربية" }).click();
    await page.waitForURL("**/ar");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
  });

  for (const country of ["RS", "ME", "MK", "US", "XX"]) {
    test(`offers nothing for ${country} (a network's country is no language there, or none belongs to it)`, async ({ page }) => {
      const asked = { n: 0 };
      await region(page, country, asked);
      await page.goto("/");
      await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
      await page.waitForTimeout(600);
      await expect(page.locator(OFFER)).toHaveCount(0);
      expect(asked.n).toBe(1);
    });
  }

  test("a failing or absent hint is no offer and no error", async ({ page }) => {
    const asked = { n: 0 };
    await region(page, null, asked);
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await page.waitForTimeout(600);
    await expect(page.locator(OFFER)).toHaveCount(0);
    expect(errors).toEqual([]);
  });

  test("asks nothing of the explorer for a visitor who has chosen", async ({ page }) => {
    const asked = { n: 0 };
    await region(page, "KW", asked);
    await page.addInitScript(() => localStorage.setItem("ltr-locale", "en"));
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await page.waitForTimeout(600);
    expect(asked.n).toBe(0);
    await expect(page.locator(OFFER)).toHaveCount(0);
  });
});

test.describe("the language menu", () => {
  test.use({ locale: "en-US" });
  test("changes the language of the page, keeps the page and the section, and is remembered", async ({ page }) => {
    await page.route("https://explorer.lataris.com/api/region", (route) => route.abort());
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto("/why#limits");
    const menu = page.locator(".site-language").getByLabel("Language");
    await expect(menu).toBeVisible();
    await menu.selectOption("es");
    await page.waitForURL("**/es/why#limits");
    await expect(page.locator("html")).toHaveAttribute("lang", "es");
    expect(await page.evaluate(() => localStorage.getItem("ltr-locale"))).toBe("es");
    // The footer has one too, labelled in the page's language.
    const footerMenu = page.getByRole("contentinfo").getByLabel(CATALOGUES.es["route.home.label"] ? "Idioma" : "Language");
    await expect(footerMenu).toBeVisible();
    await footerMenu.selectOption("ar");
    await page.waitForURL("**/ar/why#limits");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await page.getByRole("contentinfo").locator("select").selectOption("en");
    await page.waitForURL("**/why#limits");
    await expect(page.locator("html")).toHaveAttribute("lang", "en");
  });

  test("is in the navigation sheet on a phone", async ({ page }) => {
    await page.route("https://explorer.lataris.com/api/region", (route) => route.abort());
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto("/why");
    await page.getByRole("button", { name: "Menu" }).click();
    const menu = page.getByRole("navigation", { name: "Main" }).getByLabel("Language");
    await expect(menu).toBeVisible();
    await menu.selectOption("de");
    await page.waitForURL("**/de/why");
  });
});

test("the Download page's detection and files are the same in every language", async ({ page }, testInfo) => {
  test.skip(matrix(testInfo));
  const files: Record<string, string[]> = {};
  for (const locale of LOCALES) {
    await visitAs(page, VISITORS.linux);
    await page.goto(localePath(locale, "/download"));
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect(page.locator("main section.locker-here")).toHaveCount(1);
    await expect(page.locator("main section.locker-here")).toHaveAttribute("data-os", "linux");
    files[locale] = await page.$$eval("main a[href*='/releases/download/']", (as) => as.map((a) => (a as HTMLAnchorElement).href));
  }
  for (const locale of LOCALES) expect(files[locale], locale).toEqual(files.en);
  expect(files.en?.length).toBeGreaterThan(5);
});

const SAMPLE = ["/", "/download", "/faq", "/monetary-policy"] as const;

test.describe("axe, a sample of every language", () => {
  test.beforeEach(async ({ page: _page }, testInfo) => {
    test.skip(matrix(testInfo), "runs on the desktop project");
  });
  for (const locale of LOCALES) {
    for (const path of SAMPLE) {
      test(`${localePath(locale, path)} is accessible and fits 320 and 1440 px`, async ({ page }) => {
        await page.route("https://explorer.lataris.com/api/region", (route) => route.abort());
        await page.goto(localePath(locale, path));
        await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
        await accessible(page);
        await fitsWidth(page);
        await page.setViewportSize({ width: 320, height: 760 });
        await fitsWidth(page);
        await page.getByRole("button", { name: CATALOGUES[locale]["nav.menu"] ?? "Menu" }).click();
        await fitsWidth(page);
      });
    }
  }
});

test.describe("Arabic reads right to left", () => {
  test.use({ locale: "ar" });
  for (const width of [390, 1440]) {
    test(`/ar pages at ${width} px: mirrored, code stays left to right, nothing spills; screenshots`, async ({ page }, testInfo) => {
      test.skip(matrix(testInfo));
      await page.route("https://explorer.lataris.com/api/region", (route) => route.abort());
      await page.setViewportSize({ width, height: 900 });
      for (const [name, path] of [["home", "/ar"], ["why", "/ar/why"], ["download", "/ar/download"], ["mining", "/ar/mining"], ["monetary", "/ar/monetary-policy"], ["faq", "/ar/faq"]] as const) {
        await page.goto(path);
        await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
        await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
        await page.screenshot({ path: `test-results/ar-shots/ar-${name}-${width}.png`, fullPage: true });
        await fitsWidth(page);
        // The brand is at the right, the page's text starts at the right.
        const brand = await page.locator("header .brand").first().boundingBox();
        expect(brand && brand.x + brand.width / 2 > width / 2, `${path} brand on the right`).toBe(true);
        const h1 = await page.getByRole("heading", { level: 1 }).boundingBox();
        const h1Flow = await page.getByRole("heading", { level: 1 }).evaluate((el) => {
          const cs = getComputedStyle(el);
          const box = el.getBoundingClientRect();
          const range = document.createRange();
          range.selectNodeContents(el);
          const text = range.getBoundingClientRect();
          // The words end at the box's right edge (they start on the right), whether the box is the page's width or the wall's door.
          return { dir: cs.direction, gap: Math.round(box.right - text.right) };
        });
        expect(h1Flow.dir, `${path} h1 direction`).toBe("rtl");
        expect(h1Flow.gap, `${path} h1 starts on the right`).toBeLessThanOrEqual(2);
        if (path === "/ar" && width >= 1024) {
          // The home header mirrors: the language menu at the left, the navigation between it and the brand.
          const menu = await page.locator(".home-phone-header .site-language").boundingBox();
          const nav = await page.locator(".home-phone-header .site-nav").boundingBox();
          expect(menu && menu.x + menu.width / 2 < width / 2, "/ar language menu at the left").toBe(true);
          expect(menu && nav && menu.x + menu.width <= nav.x + 1, "/ar menu and navigation do not overlap").toBe(true);
        }
        // Commands, hashes and addresses are left to right.
        const rtlCode = await page.$$eval("pre, pre code", (els) => els.filter((e) => getComputedStyle(e).direction !== "ltr").length);
        expect(rtlCode, `${path}: code blocks left to right`).toBe(0);
      }
    });
  }
});
