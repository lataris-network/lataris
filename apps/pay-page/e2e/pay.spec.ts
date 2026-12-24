// The pay page against a stub of the listener's API (e2e/stub-server.mjs) under the listener's real headers:
// every state, phone and desktop, light and dark (the projects), English and Arabic, axe, and no request to
// any other host and no CSP violation.
import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { LOCALES } from "@ltr/ui-kit";
import { en } from "../src/i18n/en";
import { textsFor } from "../src/i18n/text";

const tok = (first: string) => first + "0".repeat(63);
const STATES: [string, string, RegExp][] = [
  ["1", "waiting", /Waiting for your payment/],
  ["2", "mempool", /Payment seen\. Waiting for confirmation\./],
  ["3", "confirming", /Confirmations: 3 of 10/],
  ["4", "confirmed", /Paid\./],
  ["5", "underpaid", /Received so far: 1\u00a0LTR\. Still missing: 0\.5\u00a0LTR/],
  ["6", "overpaid", /more than the amount of 1\.5\u00a0LTR/],
  ["7", "expired", /Do not pay to this address any more/],
  ["8", "late", /after the time to pay had ended/],
  ["d", "unknown", /This payment cannot be shown\. Ask the shop\./],
];

function watch(page: Page) {
  const bad: string[] = [];
  page.on("request", (r) => {
    const u = new URL(r.url());
    if (u.protocol.startsWith("http") && u.host !== "127.0.0.1:4175") bad.push(r.url());
  });
  page.on("console", (m) => {
    if (/Content Security Policy|Refused to/i.test(m.text())) bad.push(m.text());
  });
  return bad;
}

/** Every element of the page stands inside the screen's width, on both sides: a phone widens its layout to what
 * overflows, and what overflows to the left of a right-to-left page never scrolls, so neither shows in scrollWidth. */
async function fits(page: Page) {
  const width = page.viewportSize()?.width ?? 0;
  const outside = await page.evaluate((w) => {
    const out: string[] = [];
    for (const el of document.querySelectorAll("header *, main *, footer *")) {
      if (el.closest(".visually-hidden, .skip-link, svg")) continue;
      const r = el.getBoundingClientRect();
      if (r.width > 0 && (r.left < -1 || r.right > w + 1)) out.push(`${el.tagName}.${el.getAttribute("class") ?? ""} ${Math.round(r.left)}..${Math.round(r.right)} of ${w}`);
    }
    return out;
  }, width);
  expect(outside).toEqual([]);
}

/** What to pay with: the code, the address, the wallet link and the copy buttons. */
const payParts = (page: Page) => [
  page.getByRole("img", { name: "QR code of the payment link" }),
  page.locator(".pay-address-text"),
  page.getByRole("link", { name: "Open in wallet" }),
  page.getByRole("button", { name: "Copy address" }),
];

for (const [first, name, text] of STATES) {
  test(`shows the ${name} state`, async ({ page }, info) => {
    const bad = watch(page);
    await page.goto(`/i/${tok(first)}`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Payment to Corner Café");
    await expect(page.getByRole("status").filter({ hasText: text }).first()).toBeVisible();
    await expect(page.getByText("1.5", { exact: false }).first()).toBeVisible();
    await expect(page.getByText("Two coffees")).toBeVisible();
    const pays = ["waiting", "underpaid"].includes(name);
    await expect(page.getByRole("img", { name: "QR code of the payment link" })).toHaveCount(pays ? 1 : 0);
    await expect(page.getByRole("link", { name: "Open in wallet" })).toHaveCount(pays ? 1 : 0);
    const back = !pays;
    await expect(page.getByRole("link", { name: "Return to the shop" })).toHaveCount(back ? 1 : 0);
    if (back) await expect(page.getByRole("link", { name: "Return to the shop" })).toHaveAttribute("href", "https://shop.example/orders/1042");
    await expect(page.getByText("Payments go directly to the shop")).toBeVisible();
    // one h1, no horizontal scroll, axe
    await expect(page.getByRole("heading", { level: 1 })).toHaveCount(1);
    await fits(page);
    const results = await new AxeBuilder({ page }).analyze();
    expect(results.violations.map((v) => v.id)).toEqual([]);
    await page.screenshot({ path: `test-results/pay/${info.project.name}-${name}.png`, fullPage: true });
    expect(bad).toEqual([]);
  });
}

test("a waiting invoice counts down and its QR code is black on white", async ({ page }) => {
  await page.goto(`/i/${tok("1")}`);
  const clock = page.locator(".pay-clock");
  await expect(clock).toHaveText(/^1[45]:\d\d$/);
  const first = await clock.textContent();
  await expect.poll(async () => clock.textContent()).not.toBe(first);
  expect(await page.locator(".qr rect").getAttribute("fill")).toBe("#fff");
  expect(await page.locator(".qr path").getAttribute("fill")).toBe("#000");
});

test("follows the invoice live: waiting, then seen, then paid", async ({ page, request }) => {
  const t = tok("c");
  // The stub remembers a state: the project before this one left the invoice paid.
  await request.post(`/__set/${t}/waiting`);
  await page.goto(`/i/${t}`);
  await expect(page.getByRole("status").filter({ hasText: "Waiting for your payment." })).toBeVisible();
  await request.post(`/__set/${t}/mempool`);
  await expect(page.getByRole("status").filter({ hasText: "Payment seen. Waiting for confirmation." })).toBeVisible();
  await request.post(`/__set/${t}/confirmed`);
  await expect(page.getByRole("status").filter({ hasText: "Paid." })).toBeVisible();
  await expect(page.getByRole("link", { name: "Return to the shop" })).toBeVisible();
});

test("a paid invoice is still followed, so a payment taken back shows without a reload", async ({ page, request }) => {
  const t = tok("f");
  await request.post(`/__set/${t}/confirmed`);
  await page.clock.install();
  await page.goto(`/i/${t}`);
  await expect(page.getByRole("status").filter({ hasText: "Paid." })).toBeVisible();
  await request.post(`/__set/${t}/confirming`);
  await page.clock.fastForward(61_000);
  await expect(page.getByRole("status").filter({ hasText: "Payment received. Waiting for more confirmations." })).toBeVisible();
  await expect(page.getByText("Paid.")).toHaveCount(0);
});

test("a testnet invoice is marked by its network", async ({ page }) => {
  await page.goto(`/i/${tok("b")}`);
  await expect(page.locator(".net-mark")).toBeVisible();
  await expect(page.getByText("This payment is on testnet, not on the main network.")).toBeVisible();
});

test("a payment that was seen and is gone: look in the wallet first, then the code after a click", async ({ page, request }, info) => {
  const bad = watch(page);
  const t = tok("e");
  await request.post(`/__set/${t}/mempool`);
  await page.goto(`/i/${t}`);
  await expect(page.getByRole("status").filter({ hasText: "Payment seen. Waiting for confirmation." })).toBeVisible();
  await request.post(`/__set/${t}/dropped`);
  const said = page.getByRole("status").filter({ hasText: en["state.dropped"] });
  await expect(said).toContainText("Look in your wallet before you pay again.");
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  await fits(page);
  const results = await new AxeBuilder({ page }).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await page.screenshot({ path: `test-results/pay/${info.project.name}-dropped.png`, fullPage: true });
  // The same after the page is loaded again: the listener remembers it, not the page.
  await page.reload();
  await expect(said).toBeVisible();
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  await page.getByRole("button", { name: "Show how to pay" }).click();
  for (const part of payParts(page)) await expect(part).toBeVisible();
  await expect(page.getByRole("heading", { name: "How to pay" })).toBeFocused();
  await expect(said).toBeVisible();
  // Seen after all: the code goes.
  await request.post(`/__set/${t}/mempool`);
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  // Gone once more: asked once more.
  await request.post(`/__set/${t}/dropped`);
  await expect(page.getByRole("button", { name: "Show how to pay" })).toBeVisible();
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  expect(bad).toEqual([]);
});

const HIDDEN = "The code and the address are hidden until this page knows the state of the payment again.";

// Every state that asks for money: nothing paid yet, a part in blocks, a part on its way.
for (const state of ["waiting", "underpaid", "partly"]) {
  test(`hides the code when nothing was heard for a while, until a fresh answer (${state})`, async ({ page, request }, info) => {
    const t = `0c${"0".repeat(62)}`;
    await request.post(`/__set/${t}/${state}`);
    await page.clock.install();
    await page.goto(`/i/${t}`);
    for (const part of payParts(page)) await expect(part).toBeVisible();
    await page.route("**/api/invoice/**", (r) => r.abort());
    await page.clock.fastForward(50_000);
    await expect(page.getByText(HIDDEN)).toBeVisible();
    for (const part of payParts(page)) await expect(part).toHaveCount(0);
    await expect(page.getByText(en["err.retry"])).toBeVisible();
    if (state === "waiting") {
      await fits(page);
      const results = await new AxeBuilder({ page }).analyze();
      expect(results.violations.map((v) => v.id)).toEqual([]);
      await page.screenshot({ path: `test-results/pay/${info.project.name}-stale.png`, fullPage: true });
    }
    await page.unroute("**/api/invoice/**");
    await page.clock.fastForward(61_000);
    for (const part of payParts(page)) await expect(part).toBeVisible();
  });
}

test("back from sleep, the page asks at once rather than wait for the request it had open", async ({ page, request }) => {
  const t = `0d${"0".repeat(62)}`;
  await request.post(`/__set/${t}/waiting`);
  let asked = 0;
  let release = () => {};
  const held = new Promise<void>((ok) => (release = ok));
  await page.route("**/api/invoice/**", async (r) => {
    asked += 1;
    if (asked > 1) await held;
    // The page gives up on the request it had open: nothing is left to answer then.
    await r.continue().catch(() => {});
  });
  await page.clock.install();
  await page.goto(`/i/${t}`);
  for (const part of payParts(page)) await expect(part).toBeVisible();
  await expect.poll(() => asked).toBe(2);
  // Ten minutes asleep: the date has moved on, and no timer of the page has run.
  await page.clock.setSystemTime(Date.now() + 600_000);
  await expect(page.getByText(HIDDEN)).toBeVisible();
  await expect.poll(() => asked, { timeout: 10_000 }).toBe(3);
  release();
  for (const part of payParts(page)) await expect(part).toBeVisible();
});

test("paid after the time to pay: received, not \"Paid.\", and the shop decides", async ({ page, request }, info) => {
  const t = `0e${"0".repeat(62)}`;
  await request.post(`/__set/${t}/paidlate`);
  await page.goto(`/i/${t}`);
  await expect(page.getByRole("status").filter({ hasText: en["state.confirmed_late"] })).toBeVisible();
  await expect(page.getByText("Paid.")).toHaveCount(0);
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Return to the shop" })).toBeVisible();
  await fits(page);
  const results = await new AxeBuilder({ page }).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await page.screenshot({ path: `test-results/pay/${info.project.name}-paid-late.png`, fullPage: true });
});

test("asks for nothing as soon as the shop's service cannot see payments, until it can again", async ({ page, request }, info) => {
  const bad = watch(page);
  const t = `0b${"0".repeat(62)}`;
  await request.post(`/__set/${t}/waiting`);
  await page.goto(`/i/${t}`);
  for (const part of payParts(page)) await expect(part).toBeVisible();
  await request.post(`/__set/${t}/unavailable`);
  await expect(page.getByRole("status").filter({ hasText: en["err.retry"] })).toBeVisible();
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  await expect(page.locator(".pay-clock")).toHaveCount(0);
  await expect(page.getByText("Waiting for your payment.")).toHaveCount(0);
  await expect(page.getByText("expired")).toHaveCount(0);
  await fits(page);
  const results = await new AxeBuilder({ page }).analyze();
  expect(results.violations.map((v) => v.id)).toEqual([]);
  await page.screenshot({ path: `test-results/pay/${info.project.name}-unseen.png`, fullPage: true });
  await request.post(`/__set/${t}/waiting`);
  for (const part of payParts(page)) await expect(part).toBeVisible({ timeout: 15_000 });
  await expect(page.getByText(en["err.retry"])).toHaveCount(0);
  expect(bad).toEqual([]);
});

test("a tab shown again after a while asks at once, and shows no code before the answer", async ({ page }) => {
  const show = (hidden: boolean) =>
    page.evaluate((h) => {
      Object.defineProperty(document, "hidden", { configurable: true, get: () => h });
      document.dispatchEvent(new Event("visibilitychange"));
    }, hidden);
  await page.clock.install();
  await page.goto(`/i/${tok("1")}`);
  for (const part of payParts(page)) await expect(part).toBeVisible();
  await show(true);
  await page.clock.fastForward(600_000);
  let release = () => {};
  const held = new Promise<void>((ok) => (release = ok));
  const asked = page.waitForRequest("**/api/invoice/**");
  await page.route("**/api/invoice/**", async (r) => {
    await held;
    await r.continue();
  });
  await show(false);
  await asked;
  for (const part of payParts(page)) await expect(part).toHaveCount(0);
  await expect(page.getByText(HIDDEN)).toBeVisible();
  release();
  for (const part of payParts(page)) await expect(part).toBeVisible();
});

test("an unknown page says so, and an unavailable listener keeps a retry notice", async ({ page }) => {
  await page.goto(`/i/${tok("9")}`);
  await expect(page.getByText("This payment page does not exist or is no longer available.")).toBeVisible();
  await page.goto(`/i/${tok("a")}`);
  await expect(page.getByText("The payment cannot be loaded right now. Trying again.")).toBeVisible();
});

test("copies the address and the amount", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]).catch(() => {});
  await page.goto(`/i/${tok("1")}`);
  await page.getByRole("button", { name: "Copy address" }).click();
  await expect(page.getByText("Copied.").first()).toBeVisible();
  await page.getByRole("button", { name: "Copy amount" }).click();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("1.5");
});

test("every language fits the screen in the states with the longest sentences", async ({ page, request }, info) => {
  test.skip(info.project.name !== "phone", "the narrow screen only");
  await request.post(`/__set/${tok("e")}/dropped`);
  await request.post(`/__set/${tok("0")}/paidlate`);
  await page.setViewportSize({ width: 360, height: 740 });
  for (const l of LOCALES) {
    for (const first of ["0", "1", "5", "6", "7", "8", "b", "d", "e"]) {
      await page.goto(`/i/${tok(first)}`);
      await page.locator(".lang-menu select").selectOption(l);
      await expect(page.locator("html")).toHaveAttribute("lang", l);
      await fits(page);
      if (first === "5" || first === "e") await page.screenshot({ path: `test-results/pay/language-${l}${first === "e" ? "-dropped" : ""}.png`, fullPage: true });
    }
  }
});

test.describe("Arabic", () => {
  test.use({ locale: "ar", extraHTTPHeaders: { "Accept-Language": "ar" } });
  test("is right to left with the amount and address left to right, no raw key, axe clean", async ({ page }) => {
    await page.goto(`/i/${tok("5")}`);
    const x = textsFor("ar");
    await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
    await expect(page.locator("html")).toHaveAttribute("lang", "ar");
    await expect(page.getByRole("heading", { level: 1 })).toContainText("Corner Café");
    await expect(page.getByText(x.t("state.title"), { exact: true })).toBeVisible();
    expect(await page.locator("body").innerText()).not.toMatch(/\b(state|pay|shell|err|net|title|return)\.[a-z_]+\b/);
    await expect(page.locator(".pay-address-text")).toHaveAttribute("dir", "ltr");
    await fits(page);
    await page.screenshot({ path: `test-results/pay/${test.info().project.name}-arabic.png`, fullPage: true });
    const results = await new AxeBuilder({ page }).analyze();
    expect(results.violations.map((v) => v.id)).toEqual([]);
  });
});
