// The point of sale in English, Arabic (right to left) and Japanese at phone width (390 px): the keypad and a
// waiting payment request, each accessible (axe), no wider than the screen, in the page's own language and
// direction, with the amount, the address and the link kept left to right. The language menu switches and
// remembers. Screenshots go to test-results/languages for review.
import { type Page, expect, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { textsFor } from "../src/i18n/text";
import { accessible, fitsWidth, loadState } from "./harness";

const SHOTS = "test-results/languages";
mkdirSync(SHOTS, { recursive: true });

for (const [locale, dir] of [["en", "ltr"], ["ar", "rtl"], ["ja", "ltr"]] as const) {
  test.describe(`in ${locale}`, () => {
    test.use({ locale, viewport: { width: 390, height: 844 } });

    test(`the keypad and a waiting request (${locale})`, async ({ page }) => {
      const x = textsFor(locale);
      const s = loadState();
      await page.goto(s.pos);
      await expect(page.locator("html")).toHaveAttribute("lang", locale);
      await expect(page.locator("html")).toHaveAttribute("dir", dir);
      await expect(page.getByRole("heading", { level: 1, name: x.t("screen.sale") })).toBeAttached();
      await expect(page.getByRole("button", { name: x.t("keypad.enter_amount"), exact: true })).toBeDisabled();
      await fitsWidth(page);
      await accessible(page);
      await page.screenshot({ path: `${SHOTS}/${locale}-keypad.png`, fullPage: true });

      for (const c of "12.5") {
        await page.getByRole("button", { name: c === "." ? x.t("keypad.decimal") : c, exact: true }).click();
      }
      // The figure is written with the language's decimal mark, left to right.
      await expect(page.getByTestId("amount")).toHaveText(`12${x.decimal}5`);
      await expect(page.getByTestId("amount")).toHaveCSS("direction", "ltr");
      await page.getByRole("button", { name: x.t("keypad.charge", { amount: x.ltr(1_250_000_000n) }) }).click();
      await expect(page.getByTestId("status")).toHaveText(x.t("status.waiting"));
      await expect(page.locator(".pos-link code")).toHaveCSS("direction", "ltr");
      await fitsWidth(page);
      await accessible(page);
      await page.screenshot({ path: `${SHOTS}/${locale}-invoice.png`, fullPage: true });
    });
  });
}

test.describe("the language menu", () => {
  test.use({ locale: "en", viewport: { width: 390, height: 844 } });

  test("switches the page, its direction, and is remembered after a reload", async ({ page }: { page: Page }) => {
    const s = loadState();
    await page.goto(s.pos);
    const menu = page.getByRole("combobox", { name: "Language" });
    await menu.selectOption("ar");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(page.locator("html")).toHaveAttribute("lang", "ar");
    await expect(page.getByRole("heading", { level: 1, name: textsFor("ar").t("screen.sale") })).toBeAttached();
    await fitsWidth(page);
    await page.reload();
    await expect(page.locator("html")).toHaveAttribute("lang", "ar");
    await page.getByRole("combobox", { name: "اللغة" }).selectOption("ja");
    await expect(page.locator("html")).toHaveAttribute("lang", "ja");
    await expect(page.locator("html")).toHaveAttribute("dir", "ltr");
    await accessible(page);
  });

  test("a pasted amount goes through the safe parser", async ({ page, context }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => undefined);
    const s = loadState();
    await page.goto(s.pos);
    // Dispatch a paste the way the browser does; the page reads the clipboard data of the event.
    const paste = (text: string) =>
      page.evaluate((t) => {
        const data = new DataTransfer();
        data.setData("text", t);
        window.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
      }, text);
    // The till shows its keypad once it has loaded, and listens for a paste a moment after that: an event sent
    // before is lost, not queued (a slow runner showed it). Pasting the same text again changes nothing, so the
    // paste is repeated until the page has taken it.
    await expect(async () => {
      await paste("1 234.5");
      await expect(page.getByTestId("amount")).toHaveText("1234.5", { timeout: 1_000 });
    }).toPass({ timeout: 30_000 });
    await paste("1,5");
    // In English "1,5" is not "15": refused, and the amount stays.
    await expect(page.getByRole("status").filter({ hasText: "Pasted text was not used" })).toBeVisible();
    await expect(page.getByTestId("amount")).toHaveText("1234.5");
  });
});
