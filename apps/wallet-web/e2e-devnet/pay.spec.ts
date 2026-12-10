import { writeFileSync } from "node:fs";
import { expect, test } from "@playwright/test";
import { formatCoins } from "../../ui-kit/src/format";

/** An amount ("12.5") as both apps show it: all 8 decimals, no group separator in the text. */
function shownCoins(coins: string): string {
  const [whole = "0", frac = ""] = coins.split(".");
  return formatCoins(BigInt(whole) * 100_000_000n + BigInt(frac.padEnd(8, "0").slice(0, 8)), 8).replace(/\s/g, "");
}

function env(name: string): string {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set: run this through devnet/devnet.py check`);
  return v;
}

test("pay from the web wallet on the devnet, then find it in the explorer", async ({ page }) => {
  const [login, password, payTo, amount, explorer, out] = [
    env("LTR_DEVNET_LOGIN"),
    env("LTR_DEVNET_PASSWORD"),
    env("LTR_DEVNET_PAYTO"),
    env("LTR_DEVNET_AMOUNT"),
    env("LTR_DEVNET_EXPLORER"),
    env("LTR_DEVNET_OUT"),
  ];
  const shots = process.env.LTR_E2E_SHOTS;

  await page.goto(login);
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(page.getByRole("banner").locator(".net-mark")).toHaveText("Testnet");
  // The public test network's identifier is devnet; every page calls it Testnet.
  await expect(page).toHaveTitle("Overview · Lataris Wallet · Testnet");
  if (shots) await page.screenshot({ path: `${shots}/devnet-1-overview.png`, fullPage: true });

  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Send" }).click();
  await page.getByLabel("Pay to").fill(payTo);
  await page.getByLabel("Amount (LTR)").fill(amount);
  await expect(page.getByRole("radio", { name: /Normal/ })).toBeChecked();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.getByText(payTo)).toBeVisible();
  await expect(payment.locator(".payment-head")).toContainText(`${shownCoins(amount)} LTR`);
  if (shots) await page.screenshot({ path: `${shots}/devnet-2-review.png`, fullPage: true });

  const locked = await page.getByLabel("Wallet password").isVisible();
  if (locked) await page.getByLabel("Wallet password").fill(password);
  await page.getByRole("button", { name: "Send payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Payment sent" })).toBeVisible();
  const href = (await page.locator('main a[href^="/tx/"]').first().getAttribute("href")) ?? "";
  const txid = href.replace("/tx/", "");
  expect(txid).toMatch(/^[0-9a-f]{64}$/);
  writeFileSync(out, JSON.stringify({ txid }));
  if (shots) await page.screenshot({ path: `${shots}/devnet-3-sent.png`, fullPage: true });

  // The explorer follows another node: the payment reaches it over P2P.
  await page.goto(`${explorer}/tx/${txid}`);
  await expect(page.getByRole("heading", { level: 1, name: "Transaction" })).toBeVisible();
  await expect(page.getByText(txid).first()).toBeVisible();
  const paid = page.getByRole("list", { name: "Outputs" }).getByRole("listitem").filter({ hasText: `${shownCoins(amount)} LTR` });
  await expect(paid.first()).toBeVisible();
  if (shots) await page.screenshot({ path: `${shots}/devnet-4-explorer.png`, fullPage: true });
});
