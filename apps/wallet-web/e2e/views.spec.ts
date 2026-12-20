// Every page of the wallet the flows left behind, at phone size and in the dark scheme:
// accessible, and nothing wider than the screen.

import { expect, test } from "@playwright/test";
import { accessible, fitsWidth, guardContext, loadState, loginLink, newContext } from "./harness";

const s = loadState();
test.use({ baseURL: s.alice.origin });
test.beforeEach(({ context }) => guardContext(context));

test("every page reflows and passes axe", async ({ page }) => {
  await page.goto(await loginLink(s.alice));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  const txHref = await page.locator('main a[href^="/tx/"]').first().getAttribute("href");
  const pages: [string, string][] = [
    ["/", "Overview"],
    ["/send", "Send"],
    ["/receive", "Receive"],
    ["/requests", "Payment requests"],
    ["/requests/1", "Bike repair"],
    ["/history", "History"],
    [txHref ?? "/history", "Sent|Mined|Received"],
    ["/contacts", "Address book"],
    ["/settings", "Settings"],
    ["/recovery-card", "Recovery card"],
    ["/transfer", "Move a payment"],
    ["/messages", "Sign and verify messages"],
    ["/savings", "Savings"],
    ["/vaults", "Vaults"],
    ["/unlock", "Unlock the wallet"],
    ["/nowhere", "Page not found"],
  ];
  for (const [path, heading] of pages) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1, name: new RegExp(`^(${heading})$`) })).toBeVisible();
    await page.waitForLoadState("networkidle");
    await fitsWidth(page);
    await accessible(page);
    if (process.env.LTR_E2E_SHOTS) {
      const name = path === "/" ? "overview" : path.split("/")[1];
      await page.screenshot({ path: `${process.env.LTR_E2E_SHOTS}/wallet-${test.info().project.name}-${name}.png`, fullPage: true });
    }
  }
});

test("signed out, the sign-in page reflows and passes axe", async ({ browser }) => {
  const context = await newContext(browser, { baseURL: s.alice.origin });
  const page = await context.newPage();
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Sign in to your wallet" })).toBeVisible();
  await fitsWidth(page);
  await accessible(page);
  await context.close();
});
