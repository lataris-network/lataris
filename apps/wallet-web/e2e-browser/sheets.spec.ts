// The browser wallet's split recovery words (docs/WALLET.md, "Split recovery words"): a wallet made with the
// optional second backup, checked by sheets in place of three words, and restored from two of its three sheets.
// Sheets are offered only while the wallet is being created, before it is sealed; once sealed the page has none
// to show. Runs after flows.spec.ts in the same project, in a browser context of its own.

import { type BrowserContext, expect, type Page, test } from "@playwright/test";
import { heading, loadState, nav, openContext, PASSWORD, readWords, setPasswordAndCreate, testHooks, THIRD_PASSWORD } from "./harness";

const s = loadState();

test.describe.configure({ mode: "serial" });

let context: BrowserContext;
let page: Page;
const sheets: string[] = [];

test.beforeAll(async ({ browser }) => {
  context = await openContext(browser, s);
  await testHooks(context);
  page = await context.newPage();
});

test.afterAll(async () => {
  await context.close();
});

test("create with sheets: the sheets one at a time, each with a print view, then their check in place of three words", async () => {
  await page.goto("/");
  await page.getByRole("link", { name: "Create a wallet" }).click();
  const words = await readWords(page);
  expect(words).toHaveLength(24);

  await page.getByRole("button", { name: "Split the backup into sheets" }).click();
  await expect(page.getByText("Any 2 of these 3 sheets restore the wallet. One sheet alone restores nothing.")).toBeVisible();
  await expect(page.getByText("Either the 24 words, or any 2 of the 3 sheets, restore the wallet.", { exact: false })).toBeVisible();
  await page.getByRole("button", { name: "Make the sheets" }).click();

  for (const n of [1, 2, 3]) {
    const card = page.getByRole("region", { name: "Lataris wallet recovery sheet", exact: true });
    await expect(card.getByText(`Sheet ${n} of 3: any 2 restore`)).toBeVisible();
    await expect(card.getByText("Keep each sheet in a different place.")).toBeVisible();
    const items = card.getByRole("list", { name: `Words of sheet ${n} of 3, in order` }).getByRole("listitem");
    await expect(items).toHaveCount(33);
    sheets.push((await items.allInnerTexts()).map((w) => w.trim()).join(" "));
    // Not printed in the test; the button is there, and the next sheet waits for the tick.
    await expect(page.getByRole("button", { name: "Print this sheet" })).toBeVisible();
    await expect(page.getByRole("button", { name: n < 3 ? "Next sheet" : "Check the sheets" })).toBeDisabled();
    await page.getByLabel("I have written every word of this sheet, in order").check();
    await page.getByRole("button", { name: n < 3 ? "Next sheet" : "Check the sheets" }).click();
  }
  expect(new Set(sheets).size).toBe(3);

  // The check: two sheets in full, one at a time. A wrong word is named by its position.
  await heading(page, "Check your sheets");
  const typo = (sheets[1] ?? "").split(" ");
  typo[6] = "zzzz";
  await page.getByLabel("Sheet 1 of 2").fill(typo.join(" "));
  await page.getByRole("button", { name: "Add this sheet" }).click();
  await expect(page.getByText("Sheet 1: word 7 is not on the list of sheet words. Check how it is spelled.")).toBeVisible();
  await page.getByLabel("Sheet 1 of 2").fill(sheets[1] ?? "");
  await page.getByRole("button", { name: "Add this sheet" }).click();
  await expect(page.getByText("Sheet 1 was read correctly.")).toBeVisible();
  // The same sheet twice is the same sheet, whatever its case.
  await page.getByLabel("Sheet 2 of 2").fill((sheets[1] ?? "").toUpperCase());
  await page.getByRole("button", { name: "Check the sheets" }).click();
  await expect(page.getByText("Sheet 2 is the same sheet as sheet 1. Enter a different sheet.")).toBeVisible();
  await page.getByLabel("Sheet 2 of 2").fill(sheets[2] ?? "");
  await page.getByRole("button", { name: "Check the sheets" }).click();

  await heading(page, "Set a password");
  // The passphrase is chosen here, and said to be on no sheet.
  await page.getByText("Advanced", { exact: true }).click();
  await expect(page.getByText("A passphrase is never on a sheet.", { exact: false })).toBeVisible();
  await setPasswordAndCreate(page, PASSWORD);
  await heading(page, "Overview");
  // A sealed wallet has no sheets and no words to show again.
  await expect(page.getByRole("list", { name: /^Words of sheet/ })).toHaveCount(0);
  expect(await page.content()).not.toContain((sheets[0] ?? "").split(" ").slice(0, 3).join(" "));
});

test("restore from sheets: the first valid sheet says how many are needed, a sheet of nothing is refused by its word", async () => {
  await nav(page, "Settings").click();
  await heading(page, "Settings");
  await page.getByRole("button", { name: "Remove from this browser" }).click();
  await page.getByRole("button", { name: "Yes, remove the wallet" }).click();
  await heading(page, "Set up your wallet");

  await page.getByRole("link", { name: "Restore from recovery words" }).click();
  await heading(page, "Restore your wallet");
  await page.getByLabel("Sheets", { exact: true }).check();
  // The passphrase and what is said of it are under "Advanced", as on the create screen.
  await page.getByText("Advanced", { exact: true }).click();
  await expect(page.getByText("A passphrase is never on a sheet.", { exact: false })).toBeVisible();
  await page.getByLabel("New wallet password", { exact: true }).fill(THIRD_PASSWORD);
  await page.getByLabel("Type it again", { exact: true }).first().fill(THIRD_PASSWORD);

  const wrong = (sheets[0] ?? "").split(" ");
  wrong[2] = "zzzz";
  await page.getByLabel("Sheet 1", { exact: true }).fill(wrong.join(" "));
  await page.getByRole("button", { name: "Add this sheet" }).click();
  await expect(page.getByText("Sheet 1: word 3 is not on the list of sheet words. Check how it is spelled.")).toBeVisible();
  await page.getByLabel("Sheet 1", { exact: true }).fill(sheets[0] ?? "");
  await page.getByRole("button", { name: "Add this sheet" }).click();
  await expect(page.getByLabel("Sheet 2 of 2")).toBeVisible();
  await page.getByLabel("Sheet 2 of 2").fill(sheets[2] ?? "");
  await page.getByRole("button", { name: "Restore the wallet" }).click();
  await expect(page.getByText(/^Restored/)).toBeVisible({ timeout: 180_000 });
  await page.getByRole("button", { name: "Continue", exact: true }).click();
  await heading(page, "Overview");
});
