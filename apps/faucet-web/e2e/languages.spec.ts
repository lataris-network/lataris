// The faucet in every language: the page, a refused address, a claim from the first keystroke to the result,
// the proof-of-work progress and the errors, in the page's language and direction, with no raw catalogue key;
// Arabic and Japanese at 390 and 1440 px are photographed (test-results/languages) and checked with axe.
import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { LOCALE_INFO, LOCALES } from "@ltr/ui-kit";
import { textsFor } from "../src/i18n/text";

const SHOTS = "test-results/languages";
mkdirSync(SHOTS, { recursive: true });
const ADDRESS = "tlt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnaldsshnjmu";
const MAINNET_ADDRESS = "lt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnalds3wp42n";
const RAW = /\b(?:shell|form|status|addr|progress|announce|pow|claim|wallet|about|refusal|hashes|wait|net)\.[a-z0-9_]+\b/;

const STATUS = {
  network: "devnet", hrp: "tlt", amount: "50", amount_units: 5000000000, pow_bits: 10, pow_bits_base: 10, pow_bits_max: 24, challenge_secs: 600,
  limits: { per_address: 1, per_network: 3, window_secs: 86400, hourly_budget: "500", claimed_last_hour: "100", claimed_last_hour_units: 10000000000, hourly_budget_units: 50000000000 },
  queue: { unpaid: 2, batch_secs: 60, next_batch_in: 20, last_round: null, last_error: null },
  wallet: { balance: "9000", balance_units: 900000000000, address: ADDRESS },
  explorer_url: "https://explorer.example/", wallet_url: "https://wallet.example/", download_url: "https://example.org/download", operator: "the e2e test",
};

async function mock(page: Page, mode: "ok" | "limit" = "ok") {
  await page.route("**/api/**", async (route) => {
    const p = new URL(route.request().url()).pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (p === "/api/status") return json(STATUS);
    if (p === "/api/challenge") return json({ challenge: "ab".repeat(16), bits: 10, expires_at: 0, expires_in: 600 });
    if (p === "/api/claim" && mode === "limit") return json({ error: "limit", reason: "limit_address", retry_after: 5400 }, 429);
    if (p === "/api/claim") return json({ id: 7, status: "queued", address: ADDRESS, amount: "50", amount_units: 5000000000, created: 0, txid: null });
    if (p.startsWith("/api/claim/")) return json({ id: 7, status: "queued", address: ADDRESS, amount: "50", amount_units: 5000000000, created: 0, txid: null });
    return json({ error: "not found" }, 404);
  });
}

for (const locale of LOCALES) {
  test.describe(`in ${locale}`, () => {
    test.use({ locale, viewport: { width: 390, height: 844 } });

    test("the page, a refused address and a claim", async ({ page }) => {
      await mock(page);
      const x = textsFor(locale);
      await page.goto("/");
      await expect(page.locator("html")).toHaveAttribute("lang", locale);
      await expect(page.locator("html")).toHaveAttribute("dir", LOCALE_INFO[locale].dir);
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(x.t("title"));
      await expect(page).toHaveTitle(x.t("shell.title"));
      const input = page.locator("#address");
      // Another network's address is refused, in the language, with the right prefix named.
      await input.fill(MAINNET_ADDRESS);
      await page.locator("#claim").click();
      await expect(page.locator(".field-error")).toContainText("tlt1");
      await expect(page.locator(".field-error")).toHaveText(/\S{8}/);
      // A good one is claimed: progress, then the queued claim.
      await input.fill(ADDRESS);
      await page.locator("#claim").click();
      await expect(page.locator(".claim")).toBeVisible({ timeout: 60_000 });
      await expect(page.locator(".claim-status")).toHaveText(x.t("claim.queued"));
      const text = await page.locator("body").innerText();
      expect(text.match(RAW)?.[0]).toBeUndefined();
      expect(await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
    });

    test("a limit is explained with the wait", async ({ page }) => {
      await mock(page, "limit");
      const x = textsFor(locale);
      await page.goto("/");
      await page.locator("#address").fill(ADDRESS);
      await page.locator("#claim").click();
      await expect(page.locator(".error")).toContainText(x.wait(5400));
      await expect(page.locator(".error-title")).toHaveText(x.t("refusal.limit_address"));
    });
  });
}

for (const locale of ["ar", "ja"] as const) {
  for (const [width, height] of [[390, 844], [1440, 900]] as const) {
    test.describe(`${locale} at ${width}`, () => {
      test.use({ locale, viewport: { width, height } });
      test("screenshots and axe", async ({ page }) => {
        await mock(page);
        await page.goto("/");
        await expect(page.locator("#address")).toBeVisible();
        const check = async (name: string) => {
          const r = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"]).analyze();
          expect(r.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`), `axe ${locale} ${name}`).toEqual([]);
          await page.screenshot({ path: `${SHOTS}/faucet-${locale}-${width}-${name}.png`, fullPage: true });
        };
        await check("form");
        await page.locator("#address").fill(MAINNET_ADDRESS);
        await page.locator("#claim").click();
        await check("refused");
        await page.locator("#address").fill(ADDRESS);
        await page.locator("#claim").click();
        await expect(page.locator(".claim")).toBeVisible({ timeout: 60_000 });
        await check("claimed");
        await expect(page.locator(".hash code").first()).toHaveCSS("direction", "ltr");
      });
    });
  }
}

test.describe("the language menu", () => {
  test.use({ locale: "en", viewport: { width: 1280, height: 800 } });
  test("switches the page and remembers the choice", async ({ page }) => {
    await mock(page);
    await page.goto("/");
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Get testnet LTR");
    await page.getByRole("combobox", { name: "Language" }).selectOption("ar");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", "ar");
  });
});
