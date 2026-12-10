// The keypad and the invoice screen at phone size and in the dark scheme: accessible (axe) and no
// wider than the screen.

import { expect, test } from "@playwright/test";
import { accessible, fitsWidth, loadState, shownTyped } from "./harness";

test("keypad and invoice fit and are accessible", async ({ page }) => {
  const s = loadState();
  await page.goto(s.pos);
  await expect(page.getByTestId("amount")).toHaveText("0");
  await fitsWidth(page);
  await accessible(page);
  for (const c of "123456789.12345678") {
    await page.getByRole("button", { name: c === "." ? "Decimal point" : c, exact: true }).click();
  }
  await expect(page.getByTestId("amount")).toHaveText(shownTyped("123456789.12345678"));
  await fitsWidth(page);
  await page.getByRole("button", { name: "Clear" }).click();
  await page.getByRole("button", { name: "3", exact: true }).click();
  await page.getByRole("button", { name: "Charge 3 LTR" }).click();
  await expect(page.getByTestId("status")).toHaveText("Waiting for payment");
  await fitsWidth(page);
  await accessible(page);
});
