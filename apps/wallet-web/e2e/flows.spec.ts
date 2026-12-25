// Every flow of the web wallet, in order, against real services: sign in, create, unlock,
// receive, the address book, send, history, settings, restore, and cross-origin attacks.

import { readFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import { expect, type Page, test } from "@playwright/test";
import { formatCoins, GROUP_SEPARATOR } from "../../ui-kit/src/format";

/** An amount's text as the page holds it: the kit draws a white-space group separator with CSS (the
 * text has none) and writes any other separator (as the kit's Amount does). Ledgers show all eight
 * decimals (`decimals` 8); prose drops trailing zeros. */
const shownCoins = (units: number, decimals = 0): string =>
  GROUP_SEPARATOR.trim() === ""
    ? formatCoins(units, decimals).split(GROUP_SEPARATOR).join("")
    : formatCoins(units, decimals);

/** Open a page of a navigation group: the group's link in the header, then the page in the group's line. */
async function openPage(p: Page, group: string, name: string) {
  await p.getByRole("navigation", { name: "Main" }).getByRole("link", { name: group }).click();
  await p.getByRole("navigation", { name: `Pages under ${group}` }).getByRole("link", { name }).click();
}
import {
  accessible,
  csrfToken,
  fitsWidth,
  freePort,
  loadState,
  loginLink,
  mine,
  NEW_PASSWORD,
  newContext,
  PASSWORD,
  rpc,
  skipWithoutFakeCamera,
  stat,
  waitFor,
} from "./harness";

const s = loadState();
test.describe.configure({ mode: "serial" });

let page: Page;
let words: string[] = [];
let firstAddress = "";

test.beforeAll(async ({ browser }) => {
  const context = await newContext(browser, { baseURL: s.alice.origin });
  page = await context.newPage();
});

test.afterAll(async () => {
  await page.context().close();
});

test("signing in: nothing without the link, a wrong link is refused, the link works once", async () => {
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Sign in to your wallet" })).toBeVisible();
  await accessible(page);
  await page.getByLabel("Or paste the link here").fill(`${s.alice.origin}/#token=${"0".repeat(64)}`);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByText("that link is used up or expired", { exact: false })).toBeVisible();

  const link = await loginLink(s.alice);
  await page.goto(link);
  await expect(page.getByRole("heading", { level: 1, name: "Set up your wallet" })).toBeVisible();
  // The token is gone from the address bar (and so from history and bookmarks).
  expect(new URL(page.url()).hash).toBe("");
  // The network tag in the header rail names the network, capitalised (the kit's NetworkMark).
  await expect(page.getByRole("banner").getByText("Regtest", { exact: true })).toBeVisible();
  await accessible(page);

  // R-11: the link signs in once. Another browser with the same link gets nothing.
  const browser = page.context().browser();
  if (!browser) throw new Error("no browser");
  const other = await newContext(browser, { baseURL: s.alice.origin });
  const again = await other.newPage();
  await again.goto(link);
  await expect(again.getByText("that link is used up or expired", { exact: false })).toBeVisible();
  await expect(again.getByRole("heading", { level: 1, name: "Sign in to your wallet" })).toBeVisible();
  await other.close();
});

test("create: a password, 24 words, three of them checked; nothing leaves the words before the check, and a reload shows them again after the password", async () => {
  await page.getByRole("link", { name: "Create a wallet" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Create a wallet" })).toBeVisible();
  await page.getByRole("button", { name: "Create the wallet" }).click();
  await expect(page.getByText("Use at least 10 characters.")).toBeVisible();
  await page.getByLabel("Wallet password").fill(PASSWORD);
  await page.getByLabel("Type it again").fill(`${PASSWORD}!`);
  await page.getByRole("button", { name: "Create the wallet" }).click();
  await expect(page.getByText("The two passwords are different.")).toBeVisible();
  await expect(page.getByLabel("Type it again")).toHaveAttribute("aria-invalid", "true");
  await page.getByLabel("Type it again").fill(PASSWORD);
  await accessible(page);
  await page.getByRole("button", { name: "Create the wallet" }).click();

  const heading = page.getByRole("heading", { level: 1, name: "Write down your recovery words" });
  await expect(heading).toBeVisible();
  await expect(heading).toBeFocused();
  const list = page.getByRole("list", { name: "Recovery words, in order" }).getByRole("listitem");
  await expect(list).toHaveCount(24);
  words = await list.allTextContents();
  expect(new Set(words).size).toBeGreaterThan(1);
  await expect(page.getByRole("button", { name: "Continue" })).toBeDisabled();
  await accessible(page);

  // The wallet exists now, its words unchecked: nothing in the shell leads away. The lockup is not a link, the
  // lock control is not there, and neither the lockup nor back nor a typed address leaves the words.
  const brand = page.locator("header .brand");
  await expect(brand).toBeVisible();
  expect(await brand.evaluate((e) => e.tagName)).toBe("SPAN");
  await expect(page.getByRole("banner").getByRole("link")).toHaveCount(0);
  await brand.click();
  await expect(heading).toBeVisible();
  await page.goBack();
  await expect(heading).toBeVisible();
  await expect(page).toHaveURL(/\/create$/);
  await expect(list).toHaveCount(24);
  await page.evaluate(() => {
    window.history.pushState(null, "", "/receive");
    window.dispatchEvent(new PopStateEvent("popstate"));
  });
  await expect(heading).toBeVisible();
  await expect(page).toHaveURL(/\/create$/);

  await page.getByLabel("I have written down all 24 words, in order.").check();
  await page.getByRole("button", { name: "Continue" }).click();

  await expect(page.getByRole("heading", { level: 1, name: "Check your recovery words" })).toBeVisible();
  const inputs = page.getByLabel(/^Word \d+$/);
  await expect(inputs).toHaveCount(3);
  const positions: number[] = [];
  for (const label of await page.locator("label[for^='word-']").allTextContents()) {
    positions.push(Number(label.replace("Word ", "")) - 1);
  }
  // One wrong word is caught.
  for (const [i, p] of positions.entries()) {
    await inputs.nth(i).fill(i === 0 ? "wrong" : (words[p] ?? ""));
  }
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.getByText(`This is not word ${(positions[0] ?? 0) + 1}.`)).toBeVisible();
  await accessible(page);
  // "Show the words again" goes back inside the flow.
  await page.getByRole("button", { name: "Show the words again" }).click();
  await expect(heading).toBeVisible();
  await expect(list).toHaveCount(24);

  // A reload during the words (the page's memory, and the words in it, are gone; a change of language reloads too):
  // every route is the same flow from its first step, the wallet password, which shows the same words again
  // (the service answers `revealmnemonic` to a browser only until the words are first checked).
  await page.reload();
  const unchecked = page.getByText("Your recovery words have never been checked against this wallet.");
  await expect(unchecked).toBeVisible({ timeout: 30_000 });
  await expect(heading).toBeVisible();
  await expect(list).toHaveCount(0);
  await page.goto("/receive");
  await expect(unchecked).toBeVisible({ timeout: 30_000 });
  await expect(page).toHaveURL(/\/create$/);
  await expect(page.getByRole("banner").getByRole("link")).toHaveCount(0);
  await expect(page.getByRole("heading", { level: 1, name: "Receive" })).toHaveCount(0);
  await accessible(page);
  // A wrong password shows nothing.
  await page.getByLabel("Wallet password").fill("not the password");
  await page.getByRole("button", { name: "Show the words again" }).click();
  await expect(page.getByText("That password is not right.")).toBeVisible();
  await expect(list).toHaveCount(0);
  await page.getByLabel("Wallet password").fill(PASSWORD);
  await page.getByRole("button", { name: "Show the words again" }).click();
  await expect(list).toHaveCount(24);
  expect(await list.allTextContents()).toEqual(words);
  await page.getByLabel("I have written down all 24 words, in order.").check();
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check your recovery words" })).toBeVisible();
  await expect(inputs).toHaveCount(3);
  const asked: number[] = [];
  for (const label of await page.locator("label[for^='word-']").allTextContents()) {
    asked.push(Number(label.replace("Word ", "")) - 1);
  }
  for (const [i, p] of asked.entries()) {
    await inputs.nth(i).fill(words[p] ?? "");
  }
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(unchecked).toHaveCount(0);

  // Checked: the wallet's record is gone, so no browser session can read the words any more (R-11).
  const info = await rpc<{ loaded: boolean; locked: boolean; words_unchecked: boolean }>(s.alice, "getwalletinfo");
  expect(info).toMatchObject({ loaded: true, locked: true, words_unchecked: false });
  // The words are not shown again by going back, and a reload stays in the wallet.
  await page.goto("/create");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
});

test("unlock and lock", async () => {
  await page.getByRole("link", { name: /Locked/ }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Unlock the wallet" })).toBeVisible();
  await page.getByLabel("Wallet password").fill("not the password");
  await page.getByRole("button", { name: "Unlock" }).click();
  await expect(page.getByText("That password is not right.")).toBeVisible();
  await accessible(page);
  await page.getByLabel("Wallet password").fill(PASSWORD);
  // A browser unlocks for at most five minutes (R-11).
  await expect(page.getByLabel("Stay unlocked for").locator("option")).toHaveText(["5 minutes", "2 minutes", "1 minute"]);
  await page.getByLabel("Stay unlocked for").selectOption({ label: "5 minutes" });
  await page.getByRole("button", { name: "Unlock" }).click();
  await expect(page.getByText(/Unlocked · [45] min/)).toBeVisible();
  await page.getByRole("button", { name: "Lock now" }).click();
  await expect(page.getByRole("link", { name: /Locked/ })).toBeVisible();
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);
});

test("receive: one address until it is paid, a QR code, labels, coins arriving live", async () => {
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Receive" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Receive" })).toBeVisible();
  const yours = page.getByRole("region", { name: "Your address", exact: true });
  const code = yours.locator("code").first();
  await expect(code).toHaveText(/^rlt1/);
  firstAddress = (await code.textContent()) ?? "";
  await expect(page.getByRole("img", { name: new RegExp(`QR code .* to ${firstAddress}`) })).toBeVisible();
  await page.reload();
  await expect(yours.locator("code").first()).toHaveText(firstAddress);

  await page.getByLabel("Ask for an amount (optional)").fill("1.5");
  await expect(yours.getByText(`lataris:${firstAddress}?amount=1.5`)).toBeVisible();
  await expect(page.getByRole("img", { name: /for 1\.5 LTR/ })).toBeVisible();
  await page.getByLabel("Ask for an amount (optional)").fill("1.123456789");
  await expect(page.getByText("At most 8 decimal places.")).toBeVisible();
  await page.getByLabel("Ask for an amount (optional)").fill("");
  // A long label in another script: the link is valid but too long for a QR code, and the page
  // says so instead of going blank. With as long a message the link itself is too long for
  // wallets to read: it leaves both out and says why.
  const cjk = "付".repeat(256);
  await page.getByLabel("Label in the link (optional)").fill(cjk);
  await expect(yours.getByText("This payment link is too long for a QR code.", { exact: false })).toBeVisible();
  await expect(yours.getByText(`lataris:${firstAddress}?label=%E4%BB%98`, { exact: false })).toBeVisible();
  await page.getByLabel("Message in the link (optional)").fill(cjk);
  // The copy pass's words for it (src/i18n/en.ts, receive.the_label_and_message_make_the).
  await expect(yours.getByText("Shorten them to include them.", { exact: false })).toBeVisible();
  await expect(yours.getByText(`lataris:${firstAddress}`, { exact: true })).toBeVisible();
  await expect(page.getByRole("img", { name: new RegExp(`QR code .* to ${firstAddress}`) })).toBeVisible();
  await accessible(page);
  await page.getByLabel("Label in the link (optional)").fill("");
  await page.getByLabel("Message in the link (optional)").fill("");
  await fitsWidth(page);
  await accessible(page);

  await page.getByLabel("Label (optional)").fill("Savings");
  await page.getByRole("button", { name: "New address" }).click();
  const table = page.getByRole("region", { name: "Your addresses", exact: true });
  await expect(table.getByRole("row").filter({ hasText: "Savings" })).toHaveCount(1);
  const savings = (await yours.locator("code").first().textContent()) ?? "";
  expect(savings).not.toBe(firstAddress);

  // Mine to the first address: the overview shows it without reloading.
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Overview" }).click();
  await mine(s, 101, firstAddress);
  await expect(stat(page, "Available")).toHaveText(`${shownCoins(100_0000_0000, 8)} LTR`);
  await expect(stat(page, "Maturing")).toHaveText(`${shownCoins(4950_0000_0000, 8)} LTR`);
  await expect(page.getByTestId("announcer")).toHaveText("Coins received. Your balance went up.");
  await expect(page.getByRole("region", { name: "Recent transactions", exact: true }).getByRole("row")).toHaveCount(6);
  await accessible(page);
});

test("address book: checked addresses, add, remove", async () => {
  await openPage(page, "Send", "Address book");
  await expect(page.getByRole("heading", { level: 1, name: "Address book" })).toBeVisible();
  await expect(page.getByText("Your address book is empty.")).toBeVisible();
  await page.getByRole("button", { name: "Add to address book" }).click();
  await expect(page.getByText("Give it a name.")).toBeVisible();
  await page.getByLabel("Name").fill("Bob");
  await page.getByLabel("Address", { exact: true }).fill("lt1notanaddress");
  await page.getByRole("button", { name: "Add to address book" }).click();
  await expect(page.getByText(/Not a valid address for this network/)).toBeVisible();
  await page.getByLabel("Address", { exact: true }).fill(firstAddress);
  await page.getByRole("button", { name: "Add to address book" }).click();
  await expect(page.getByText("That is one of your own addresses")).toBeVisible();
  await page.getByLabel("Address", { exact: true }).fill(s.bob.address);
  await page.getByRole("button", { name: "Add to address book" }).click();
  const contacts = page.getByRole("region", { name: "In your address book", exact: true });
  await expect(contacts.getByRole("rowheader", { name: "Bob" })).toBeVisible();

  await page.getByLabel("Name").fill("Mallory");
  await page.getByLabel("Address", { exact: true }).fill(s.bob.address.replace(/.$/, (c) => (c === "q" ? "p" : "q")));
  await page.getByRole("button", { name: "Add to address book" }).click();
  await expect(page.getByText(/Not a valid address/), "a one-character typo fails the checksum").toBeVisible();

  await page.getByRole("button", { name: "Remove Bob" }).click();
  await page.getByRole("button", { name: "Keep" }).click();
  await expect(contacts.getByRole("rowheader", { name: "Bob" })).toBeVisible();
  await fitsWidth(page);
  await accessible(page);
});

test("send: a contact, the fee choice, a review, the password, then history", async () => {
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Send" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Send" })).toBeVisible();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("Enter the address to pay.")).toBeVisible();
  await expect(page.getByText("Enter an amount.")).toBeVisible();

  // A pasted payment link fills the address and the amount.
  await page.getByLabel("Pay to").fill(`lataris:${s.bob.address}?amount=250`);
  await expect(page.getByLabel("Pay to")).toHaveValue(s.bob.address);
  await expect(page.getByLabel("Amount (LTR)")).toHaveValue("250");
  await expect(page.getByText("Bob (from your address book)")).toBeVisible();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("That is more than your available balance.")).toBeVisible();

  await page.getByLabel("Pay to").fill("");
  await page.getByLabel("Or pick from your address book").selectOption({ label: "Bob" });
  await expect(page.getByLabel("Pay to")).toHaveValue(s.bob.address);
  await page.getByLabel("Amount (LTR)").fill("12.5");
  await expect(page.getByRole("radio", { name: /Normal/ })).toBeChecked();
  await page.getByRole("radio", { name: /Custom/ }).check();
  await page.getByLabel("Fee rate (unit/vB)").fill("3");
  await accessible(page);
  await page.getByRole("button", { name: "Review payment" }).click();

  const heading = page.getByRole("heading", { level: 1, name: "Check the payment" });
  await expect(heading).toBeVisible();
  await expect(heading).toBeFocused();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.getByText("Bob", { exact: true })).toBeVisible();
  await expect(payment.getByText(s.bob.address)).toBeVisible();
  await expect(payment.locator(".payment-head")).toContainText(`${shownCoins(12_5000_0000, 8)} LTR`);
  await expect(payment.locator(".ledger-row").filter({ hasText: "Network fee" })).toContainText("3 unit/vB");
  await accessible(page);

  // Locked: the password is asked for here; a wrong one sends nothing.
  await page.getByLabel("Wallet password").fill("nope nope nope");
  await page.getByRole("button", { name: "Send payment" }).click();
  await expect(page.getByText("That password is not right.")).toBeVisible();
  expect(await rpc<unknown[]>(s.node, "getrawmempool")).toEqual([]);
  await page.getByLabel("Wallet password").fill(PASSWORD);
  await page.getByRole("button", { name: "Send payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Payment sent" })).toBeVisible();
  await expect(page.getByText("12.5 LTR is on its way.")).toBeVisible();
  const first = ((await page.locator('main a[href^="/tx/"]').first().getAttribute("href")) ?? "").replace("/tx/", "");
  expect(first).toMatch(/^[0-9a-f]{64}$/);
  expect(await rpc<string[]>(s.node, "getrawmempool")).toEqual([first]);
  // Unlocked just to sign, locked again straight after.
  await expect(page.getByRole("link", { name: /Locked/ })).toBeVisible();
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);

  // R-10: while it waits, the payment can be sped up: the same payment, a higher fee.
  await page.locator('main a[href^="/tx/"]').first().click();
  const speed = page.getByRole("region", { name: "Waiting too long?", exact: true });
  await expect(speed.getByText("This payment pays 3 unit/vB", { exact: false })).toBeVisible();
  await speed.getByRole("button", { name: "Speed it up" }).click();
  await expect(speed.locator(".ledger-row").filter({ hasText: "New network fee" })).toBeVisible();
  // The new payment in full before signing: Bob's address and amount, the change back, the new fee.
  const signing = speed.getByRole("group", { name: "The payment to sign" });
  await expect(signing.getByText(s.bob.address)).toBeVisible();
  await expect(signing.locator(".ledger-row").filter({ hasText: /^Pays/ })).toContainText(shownCoins(1_250_000_000, 8));
  await expect(signing.locator(".ledger-row").filter({ hasText: "Change back to you" })).toHaveCount(1);
  await accessible(page);
  await speed.getByLabel("Wallet password").fill(PASSWORD);
  await speed.getByRole("button", { name: "Replace the payment" }).click();
  await expect(page).not.toHaveURL(new RegExp(first));
  const txid = new URL(page.url()).pathname.replace("/tx/", "");
  expect(txid).toMatch(/^[0-9a-f]{64}$/);
  await expect(page.getByText(txid)).toBeVisible();
  expect(await rpc<string[]>(s.node, "getrawmempool")).toEqual([txid]);
  expect((await rpc<{ status: string }>(s.alice, "gettransaction", [first])).status).toBe("dropped");
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);

  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "History" }).click();
  await expect(page.getByRole("row").filter({ hasText: "Dropped" })).toHaveCount(1);
  const row = page
    .getByRole("row")
    .filter({ has: page.getByRole("link", { name: "Sent" }) })
    .filter({ hasNotText: "Dropped" });
  await expect(row.getByText("Pending")).toBeVisible();
  await expect(row).toContainText("12.5");
  await mine(s, 1, s.bob.address);
  await expect(row.getByText("1 confirmation")).toBeVisible();
  await waitFor("Bob's wallet to see the payment", 20_000, async () => {
    const b = await rpc<{ confirmed_units: number }>(s.bob, "getbalances");
    return b.confirmed_units === 1_250_000_000 ? true : undefined;
  });

  await row.getByRole("link", { name: "Sent" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Sent" })).toBeVisible();
  await expect(page.getByRole("region", { name: "Outputs", exact: true }).getByText("Bob", { exact: true })).toBeVisible();
  await expect(page.getByText(txid)).toBeVisible();
  // The meter shows the work on top of the payment (gettransactionwork, ADR 0014), not a block count.
  // Regtest blocks here come a fraction of a second apart, so one block is little work at that rate.
  await expect(
    page.getByRole("meter", { name: "The network’s work on top of this payment, towards the wait for large amounts" }),
  ).toBeVisible();
  await expect(page.getByText(/of the network’s work is on top of this payment\./)).toBeVisible();
  await expect(page.getByText("Small payments usually wait for about a minute", { exact: false })).toBeVisible();
  await expect(page.getByText("Each confirmation makes a payment harder to reverse.", { exact: false })).toBeVisible();
  await fitsWidth(page);
  await accessible(page);
});

test("a payment received at a low fee is sped up with a child payment", async () => {
  // R-10: Bob pays Alice at the minimum fee rate; Alice pays the fee for both from the browser.
  const to = await rpc<string>(s.alice, "getreceiveaddress", []);
  await rpc(s.bob, "unlock", ["bob wallet password", 60]);
  const parent = (await rpc<{ txid: string }>(s.bob, "send", [to, "2", 1])).txid;
  await waitFor("Alice's wallet to see the payment", 20_000, async () => {
    const t = await rpc<{ status: string }>(s.alice, "gettransaction", [parent]).catch(() => undefined);
    return t?.status === "pending" ? true : undefined;
  });
  await page.goto(`/tx/${parent}`);
  await expect(page.getByRole("heading", { level: 1, name: "Received" })).toBeVisible();
  const speed = page.getByRole("region", { name: "Waiting too long?", exact: true });
  await expect(speed.getByText("The sender chose a low fee.", { exact: false })).toBeVisible();
  await speed.getByRole("button", { name: "Speed it up" }).click();
  await expect(speed.locator(".figure").filter({ hasText: "Fee you pay" })).toBeVisible();
  await accessible(page);
  await speed.getByLabel("Wallet password").fill(PASSWORD);
  await speed.getByRole("button", { name: "Pay the fee" }).click();
  await expect(page).not.toHaveURL(new RegExp(parent));
  const child = new URL(page.url()).pathname.replace("/tx/", "");
  expect(child).toMatch(/^[0-9a-f]{64}$/);
  await expect(page.getByRole("heading", { level: 1, name: "To yourself" })).toBeVisible();
  const pool = await rpc<string[]>(s.node, "getrawmempool");
  expect(pool.sort()).toEqual([parent, child].sort());
  const entry = async (id: string) => rpc<{ fee_units: number; vsize: number }>(s.node, "getmempoolentry", [id]);
  const [p, c] = [await entry(parent), await entry(child)];
  expect((p.fee_units + c.fee_units) / (p.vsize + c.vsize)).toBeGreaterThan(1);
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);
  await mine(s, 1, s.bob.address);
  await expect(page.getByText("1 confirmation")).toBeVisible();
});

test("a page on another origin cannot use the wallet (CSRF), nor frame it", async () => {
  const port = await freePort();
  const attacker: Server = createServer((_req, res) => {
    res.setHeader("content-type", "text/html");
    res.end(`<!doctype html><title>prize</title>
      <iframe src="${s.alice.origin}/" title="wallet"></iframe>
      <form id="f" method="post" action="${s.alice.origin}/api/rpc" enctype="text/plain">
        <input name='{"jsonrpc":"2.0","id":1,"method":"getnewaddress","params":["pwned-form"],"x":"' value='"}'>
      </form>
      <script>
        fetch("${s.alice.origin}/api/rpc", { method: "POST", credentials: "include", mode: "no-cors",
          headers: { "content-type": "text/plain" },
          body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "getnewaddress", params: ["pwned-fetch"] }) })
          .finally(() => document.getElementById("f").submit());
      </script>`);
  });
  await new Promise<void>((r) => attacker.listen(port, "127.0.0.1", r));
  const evil = await page.context().newPage();
  try {
    const refused = evil.waitForResponse((r) => r.url().endsWith("/api/rpc") && r.request().method() === "POST");
    await evil.goto(`http://127.0.0.1:${port}/`);
    expect((await refused).status()).toBe(403);
    await evil.waitForURL(`${s.alice.origin}/api/rpc`);
    // Refused for its origin, or for the CSRF token it cannot have (whichever the service checks first).
    await expect(evil.getByText(/cross-origin request refused|missing or wrong CSRF token/)).toBeVisible();
  } finally {
    await evil.close();
    attacker.close();
  }
  // Browsers send a 127.0.0.1 cookie to every port, so the cookie alone gives nothing: without the
  // X-CSRF-Token of the sign-in, even a same-origin request carrying the session cookie is refused.
  const bare = await page.request.get("/api/session");
  expect(bare.status()).toBe(403);
  expect(await bare.json()).toEqual({ error: "missing or wrong CSRF token" });
  const call = await page.request.post("/api/rpc", {
    headers: { origin: s.alice.origin, "content-type": "application/json" },
    data: { jsonrpc: "2.0", id: 1, method: "getnewaddress", params: ["pwned-cookie"] },
  });
  expect(call.status()).toBe(403);
  // With the tab's token the same session answers, and the answer never carries the token.
  const token = await csrfToken(page);
  expect(token).not.toBe("");
  const ok = await page.request.get("/api/session", { headers: { "x-csrf-token": token } });
  expect(ok.status()).toBe(200);
  expect(await ok.json()).not.toHaveProperty("csrf");
  const labels = await rpc<Record<string, string>>(s.alice, "listlabels");
  expect(Object.values(labels)).not.toContain("pwned-fetch");
  expect(Object.values(labels)).not.toContain("pwned-form");
  expect(Object.values(labels)).not.toContain("pwned-cookie");
  // The wallet refuses to be framed.
  const r = await page.request.get("/");
  expect(r.headers()["x-frame-options"]).toBe("DENY");
  expect(r.headers()["content-security-policy"]).toContain("frame-ancestors 'none'");
});

test("settings: change the password, check the recovery words, sign out", async () => {
  await page.goto("/settings");
  await expect(page.getByRole("heading", { level: 1, name: "Settings" })).toBeVisible();
  const change = page.getByRole("region", { name: "Change password", exact: true });
  await change.getByLabel("Current password").fill("wrong wrong wrong");
  await change.getByLabel("New password").fill(NEW_PASSWORD);
  await change.getByLabel("Type it again").fill(NEW_PASSWORD);
  await change.getByRole("button", { name: "Change password" }).click();
  await expect(change.getByText("That password is not right.")).toBeVisible();
  await change.getByLabel("Current password").fill(PASSWORD);
  await change.getByRole("button", { name: "Change password" }).click();
  await expect(change.getByText("The password is changed.")).toBeVisible();

  // R-11: the browser checks a paper copy against three words; it never shows them again.
  const check = page.getByRole("region", { name: "Recovery words", exact: true });
  await expect(check.getByRole("button", { name: /Show recovery words/ })).toHaveCount(0);
  const answer = async (password: string, wrong: boolean) => {
    await check.getByRole("button", { name: "Check my recovery words" }).click();
    await expect(check.getByLabel(/^Word \d+$/)).toHaveCount(3);
    const labels = (await check.locator("label").allTextContents()).filter((t) => /^Word \d+$/.test(t.trim()));
    expect(labels).toHaveLength(3);
    for (const [i, label] of labels.entries()) {
      const pos = Number(label.replace("Word ", ""));
      await check.getByLabel(label, { exact: true }).fill(wrong && i === 1 ? "notaword" : (words[pos - 1] ?? ""));
    }
    await check.getByLabel("Wallet password").fill(password);
    await check.getByRole("button", { name: "Check the words" }).click();
  };
  await answer(PASSWORD, false);
  await expect(check.getByText("That password is not right.")).toBeVisible();
  await answer(NEW_PASSWORD, true);
  await expect(check.getByText("Those words do not match.", { exact: false })).toBeVisible();
  await answer(NEW_PASSWORD, false);
  await expect(check.getByText("Your recovery words match.")).toBeVisible();
  await accessible(page);

  await page.getByRole("button", { name: "Sign out" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Sign in to your wallet" })).toBeVisible();
  await expect(page.getByText("You are signed out.")).toBeVisible();
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Sign in to your wallet" })).toBeVisible();
});

test("restore in another wallet service: the same addresses and balance", async () => {
  await page.goto(await loginLink(s.carol));
  await expect(page.getByRole("heading", { level: 1, name: "Set up your wallet" })).toBeVisible();
  await page.getByRole("link", { name: "Restore from recovery words" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Restore a wallet" })).toBeVisible();
  // Old payment requests do not come back; their addresses are not handed out again (SPEC [WAL-8]).
  await expect(page.getByText("Payment requests do not come back.")).toBeVisible();
  await expect(page.getByText("Do not let anyone pay an old payment link", { exact: false })).toBeVisible();
  await page.getByLabel("Recovery words").fill(words.slice(0, 23).join(" "));
  await expect(page.getByText("23 of 24.")).toBeVisible();
  await page.getByLabel("Wallet password").fill("carol's restore password");
  await page.getByLabel("Type it again").fill("carol's restore password");
  await page.getByRole("button", { name: "Restore the wallet" }).click();
  await expect(page.getByText("Enter all 24 words (23 so far).")).toBeVisible();
  await page.getByLabel("Recovery words").fill(words.join("\n").toUpperCase());
  await accessible(page);
  // A slow service (a starved CI runner): the wallet is loaded on the service, and the page's poll sees it,
  // before the answer to the restore reaches the page. The notice must survive that.
  await page.route("**/api/rpc", async (route) => {
    if (!(route.request().postData() ?? "").includes('"createwallet"')) return route.continue();
    const answer = await route.fetch();
    await page.waitForTimeout(3_500); // two polls of the wallet's info (1.5 s each)
    await route.fulfill({ response: answer });
  });
  await page.getByRole("button", { name: "Restore the wallet" }).click();
  // The service stretches the password (Argon2id, twice) and derives the first addresses in a debug build
  // before it answers; the button says "Restoring…" meanwhile. That is seconds of CPU work: 18 s on a CI
  // runner shared with three other Playwright suites.
  await expect(page.getByText("Wallet restored and locked.", { exact: false })).toBeVisible({ timeout: 60_000 });
  await page.unroute("**/api/rpc");

  const alice = await rpc<{ total_units: number }>(s.alice, "getbalances");
  await expect(stat(page, "Total")).toHaveText(`${shownCoins(alice.total_units, 8)} LTR`);
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Receive" }).click();
  await expect(page.getByRole("region", { name: "Your addresses", exact: true }).locator(`code[title="${firstAddress}"]`)).toBeVisible();
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "History" }).click();
  const count = async (w: typeof s.alice) => (await rpc<{ txcount: number }>(w, "getwalletinfo")).txcount;
  // 101 coinbases, the payment to Bob, Bob's payment back and its child. Alice also remembers the
  // payment she replaced (dropped); the chain never had it, so a restore cannot know it.
  expect(await count(s.carol)).toBe(104);
  expect(await count(s.alice)).toBe(105);
  await expect(page.getByRole("link", { name: "Sent" })).toHaveCount(1);
  await expect(page.locator(".pager-pos")).toHaveText("Page 1 of 5");
  await page.getByRole("link", { name: "Older" }).click();
  await expect(page.locator(".pager-pos")).toHaveText("Page 2 of 5");
});

test("payment requests: make one, a payment arrives, its status follows the chain", async () => {
  // SPEC [WAL-8]. After the restore test, so the transaction counts above stay as they are.
  await page.goto(await loginLink(s.alice));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await openPage(page, "Receive", "Requests");
  await expect(page.getByRole("heading", { level: 1, name: "Payment requests" })).toBeVisible();
  const list = page.getByRole("region", { name: "Your requests", exact: true });
  await expect(list.getByText("No requests yet.")).toBeVisible();
  const form = page.getByRole("region", { name: "New request", exact: true });
  await form.getByRole("button", { name: "Make request" }).click();
  await expect(form.getByText("Enter an amount.")).toBeVisible();
  await form.getByLabel("Amount (LTR)").fill("1.123456789");
  await form.getByRole("button", { name: "Make request" }).click();
  await expect(form.getByText("At most 8 decimal places.")).toBeVisible();
  await form.getByLabel("Amount (LTR)").fill("1.25");
  await form.getByLabel("What it is for (optional)").fill("Bike repair");
  await form.getByLabel("Note to the payer (optional)").fill("Thanks & see you");
  await form.getByLabel("Waits for payment for").selectOption({ label: "1 hour" });
  await form.getByRole("button", { name: "Make request" }).click();
  await expect(form.getByText("Request 1 is ready", { exact: false })).toBeVisible();

  const inv = await rpc<{ address: string; uri: string; expires: number; created: number }>(s.alice, "getinvoice", [1]);
  expect(inv.expires - inv.created).toBe(3600);
  expect(inv.uri).toBe(`lataris:${inv.address}?amount=1.25&label=Bike%20repair&message=Thanks%20%26%20see%20you`);
  await expect(form.getByText(inv.uri)).toBeVisible();
  await expect(form.locator("code").filter({ hasText: new RegExp(`^${inv.address}$`) })).toBeVisible();
  await expect(form.getByRole("img", { name: `QR code of payment request 1, 1.25 LTR to ${inv.address}` })).toBeVisible();
  await expect(form.getByRole("button", { name: "Copy the payment link of request 1" })).toBeVisible();
  // Its own address: not the one the Receive page shows.
  expect(await rpc<string>(s.alice, "getreceiveaddress", [])).not.toBe(inv.address);
  const row = list.getByRole("row").filter({ hasText: "Bike repair" });
  await expect(row.getByText("Waiting for payment")).toBeVisible();
  await fitsWidth(page);
  await accessible(page);

  // Bob pays it exactly: seen, then in a block. The page follows without a reload.
  await rpc(s.bob, "unlock", ["bob wallet password", 60]);
  await rpc(s.bob, "send", [inv.address, "1.25", 2]);
  await expect(row.getByText("Payment seen, not in a block yet")).toBeVisible();
  await mine(s, 1, s.bob.address);
  await expect(row.getByText("Paid · 1 confirmation")).toBeVisible();
  await row.getByRole("link", { name: "Bike repair" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Bike repair" })).toBeVisible();
  const status = page.getByRole("region", { name: "Status", exact: true });
  await expect(status.getByRole("status")).toHaveText("Paid · 1 confirmation");
  await expect(status.locator(".ledger-row").filter({ hasText: "Received" })).toContainText(`${shownCoins(1_2500_0000, 8)} LTR`);
  await expect(status.locator(".ledger-row").filter({ hasText: "Note to the payer" })).toContainText("Thanks & see you");
  await expect(status.getByRole("meter", { name: "Confirmations towards the wait for large amounts" })).toHaveAttribute("value", "1");
  await expect(status.getByText("Each confirmation makes a payment harder to reverse.", { exact: false })).toBeVisible();
  await expect(page.getByRole("img", { name: /QR code of payment request 1/ })).toBeVisible();
  await fitsWidth(page);
  await accessible(page);

  // A label and a note within 256 characters each, but a link longer than wallets read: refused
  // by the service, and the page stays.
  await page.getByRole("link", { name: "All requests" }).click();
  const again = page.getByRole("region", { name: "New request", exact: true });
  await again.getByLabel("Amount (LTR)").fill("1");
  await again.getByLabel("What it is for (optional)").fill("付".repeat(256));
  await again.getByLabel("Note to the payer (optional)").fill("付".repeat(256));
  await again.getByRole("button", { name: "Make request" }).click();
  await expect(again.getByRole("alert")).toContainText("at most 4096 are allowed");
  await expect(page.getByRole("heading", { level: 1, name: "Payment requests" })).toBeVisible();
  expect(await rpc<unknown[]>(s.alice, "listinvoices", [])).toHaveLength(1);
});

test("send: a payment link fills the form, a link for another network is refused", async () => {
  const bill = await rpc<{ id: number; address: string; uri: string }>(s.bob, "createinvoice", {
    amount: "0.5",
    label: "Bob's shop",
    message: "Order 7",
  });
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Send" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Send" })).toBeVisible();
  const payTo = page.getByLabel("Pay to");

  // The same request, but for main: refused, and nothing is filled in.
  const mainUri = bill.uri.replace(/^lataris:rlt1/, "lataris:lt1");
  await payTo.fill(mainUri);
  await expect(page.getByText("asks for a payment on main, and this wallet is on regtest", { exact: false })).toBeVisible();
  await expect(page.getByLabel("Amount (LTR)")).toHaveValue("");
  await payTo.fill(`${bill.uri}&req-pop=1`);
  await expect(page.getByText("which this wallet does not understand", { exact: false })).toBeVisible();
  await expect(page.getByLabel("Amount (LTR)")).toHaveValue("");

  await payTo.fill(bill.uri);
  await expect(payTo).toHaveValue(bill.address);
  await expect(page.getByLabel("Amount (LTR)")).toHaveValue("0.5");
  const note = page.getByRole("status").filter({ hasText: "From a payment link." });
  await expect(note).toContainText("It asks for 0.5 LTR to the address above.");
  await expect(note).toContainText("For: Bob's shop");
  await expect(note).toContainText("Message: Order 7");
  await expect(page.getByText("A valid address.")).toBeVisible();
  await accessible(page);
  await page.getByRole("button", { name: "Review payment" }).click();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.getByText(bill.address)).toBeVisible();
  await expect(payment.locator(".payment-head")).toContainText(`${shownCoins(5000_0000, 8)} LTR`);
  await page.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await page.getByRole("button", { name: "Send payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Payment sent" })).toBeVisible();
  await waitFor("Bob's request to see the payment", 20_000, async () => {
    const b = await rpc<{ status: string; received_units: number }>(s.bob, "getinvoice", [bill.id]);
    return b.status === "pending" && b.received_units === 50_000_000 ? true : undefined;
  });

  // The same link in the page address, as written: its own "&" and escapes stay its own.
  await page.goto(`/send?uri=${bill.uri}`);
  await expect(page.getByLabel("Pay to")).toHaveValue(bill.address);
  await expect(page.getByLabel("Amount (LTR)")).toHaveValue("0.5");
  const fromPage = page.getByRole("status").filter({ hasText: "From a payment link." });
  await expect(fromPage).toContainText("For: Bob's shop");
  await expect(fromPage).toContainText("Message: Order 7");
  // Or encoded as a whole.
  await page.goto(`/send?uri=${encodeURIComponent(bill.uri)}`);
  await expect(page.getByLabel("Pay to")).toHaveValue(bill.address);
  await expect(fromPage).toContainText("For: Bob's shop");
  await accessible(page);
});

test("send: choose coins, freeze one, the dust warning and the fee cap", async () => {
  await page.goto("/send");
  await expect(page.getByRole("heading", { level: 1, name: "Send" })).toBeVisible();
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByLabel("Amount (LTR)").fill("1");
  const custom = async (rate: string) => {
    await page.getByRole("radio", { name: /Custom/ }).check();
    await page.getByLabel("Fee rate (unit/vB)").fill(rate);
  };

  // Choose coins: a list with check boxes; a frozen coin cannot be ticked. The list is listunspent's order.
  const listed = await rpc<{ spendable: boolean; frozen: boolean }[]>(s.alice, "listunspent");
  const index = listed.findIndex((c) => c.spendable && !c.frozen);
  expect(index).toBeGreaterThanOrEqual(0);
  await page.getByText("Choose coins", { exact: true }).click();
  const panel = page.getByRole("group", { name: "Coins to spend" });
  await expect(panel).toBeVisible();
  await expect(panel.getByText("The wallet chooses the coins.")).toBeVisible();
  const coin = panel.locator("li.coin").nth(index);
  await coin.getByRole("button", { name: /^Freeze the coin/ }).click();
  await expect(coin.getByRole("button", { name: /^Unfreeze the coin/ })).toBeVisible();
  await expect(coin.getByRole("checkbox")).toBeDisabled();
  await expect(coin.getByText("frozen", { exact: true })).toBeVisible();
  const frozen = await rpc<{ frozen: boolean }[]>(s.alice, "listunspent");
  expect(frozen.filter((c) => c.frozen)).toHaveLength(1);
  await accessible(page);
  await coin.getByRole("button", { name: /^Unfreeze the coin/ }).click();
  await expect(coin.getByRole("checkbox")).toBeEnabled();
  await coin.getByRole("checkbox").check();
  await expect(panel.getByText("1 coin chosen", { exact: false })).toBeVisible();

  // The fee cap: a custom rate above 100 units/vB needs "Allow a high fee".
  await custom("101");
  await expect(page.getByText("Above this wallet’s cap of 100 unit/vB. Allow a high fee below to use it.")).toBeVisible();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("alert").filter({ hasText: "above this wallet's cap of 100 units/vB" })).toBeVisible();
  const allowHigh = page.getByLabel("Allow a high fee for this payment");
  await allowHigh.check();
  // The tick belongs to the choice it was made for: another speed takes the notice and the tick
  // away, so it cannot lift the cap unseen; back above the cap, it must be ticked again.
  await page.getByRole("radio", { name: /^Normal/ }).check();
  await expect(allowHigh).toHaveCount(0);
  await custom("101");
  await expect(allowHigh).not.toBeChecked();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("alert").filter({ hasText: "above this wallet's cap of 100 units/vB" })).toBeVisible();
  await allowHigh.check();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.locator(".ledger-row").filter({ hasText: "Coins spent" })).toContainText("1 input (chosen by you)");
  await page.getByRole("button", { name: "Change something" }).click();

  // The dust warning: 0.0001 LTR at 10 units/vB costs more to spend than it holds.
  await custom("10");
  await page.getByLabel("Amount (LTR)").fill("0.0001");
  const warning = page.getByRole("status").filter({ hasText: "This payment costs more to use than it is worth." });
  await expect(warning).toBeVisible();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("Tick “Send it anyway”", { exact: false })).toBeVisible();
  await accessible(page);
  await page.getByLabel("Send it anyway").check();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  await expect(payment.locator(".payment-head")).toContainText(`${shownCoins(1_0000, 8)} LTR`);
  // A larger amount clears the warning.
  await page.getByRole("button", { name: "Change something" }).click();
  await custom("10");
  await page.getByLabel("Amount (LTR)").fill("0.01");
  await expect(warning).toHaveCount(0);
});

test("a speed-up above the fee cap is refused until a high fee is allowed for it", async () => {
  // A payment at 90 units/vB, under the cap of 100: a replacement asks for at least a quarter more.
  await rpc(s.alice, "unlock", { password: NEW_PASSWORD, timeout: 60 });
  const first = (await rpc<{ txid: string }>(s.alice, "send", { address: s.bob.address, amount: "1", fee_rate: 90 })).txid;
  await rpc(s.alice, "lock");
  const before = (await rpc<string[]>(s.node, "getrawmempool")).sort();
  expect(before).toContain(first);
  await page.goto(`/tx/${first}`);
  const speed = page.getByRole("region", { name: "Waiting too long?", exact: true });
  await speed.getByRole("button", { name: "Speed it up" }).click();
  await expect(speed.getByRole("alert")).toContainText("above this wallet's cap of 100 units/vB");
  const allow = speed.getByLabel("Allow a high fee for this speed-up");
  await expect(allow).not.toBeChecked();
  await accessible(page);
  expect((await rpc<string[]>(s.node, "getrawmempool")).sort()).toEqual(before);
  await allow.check();
  await speed.getByRole("button", { name: "Speed it up" }).click();
  await expect(speed.locator(".ledger-row").filter({ hasText: "New network fee" })).toBeVisible();
  await speed.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await speed.getByRole("button", { name: "Replace the payment" }).click();
  await expect(page).not.toHaveURL(new RegExp(first));
  const txid = new URL(page.url()).pathname.replace("/tx/", "");
  const after = await rpc<string[]>(s.node, "getrawmempool");
  expect(after).toContain(txid);
  expect(after).not.toContain(first);
  const entry = await rpc<{ fee_units: number; vsize: number }>(s.node, "getmempoolentry", [txid]);
  expect(entry.fee_units / entry.vsize).toBeGreaterThan(100);
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);
  await mine(s, 1, s.bob.address);
});

test("settings: labels exported to a file and imported from one", async () => {
  await page.goto("/settings");
  const labels = page.getByRole("region", { name: "Labels", exact: true });
  const download = page.waitForEvent("download");
  await labels.getByRole("button", { name: "Export labels" }).click();
  const file = await download;
  expect(file.suggestedFilename()).toMatch(/^lataris-labels-\d{4}-\d{2}-\d{2}\.jsonl$/);
  const path = await file.path();
  const text = readFileSync(path, "utf8");
  const exported = await rpc<string>(s.alice, "exportlabels");
  expect(text).toBe(exported);
  for (const line of text.split("\n").filter(Boolean)) {
    expect(["addr", "tx", "output"]).toContain((JSON.parse(line) as { type: string }).type);
  }

  const txid = (await rpc<{ txid: string }[]>(s.alice, "listtransactions", { count: 1 }))[0]?.txid ?? "";
  const good = `{"type":"tx","ref":"${txid}","label":"From the e2e test"}\n{"type":"xpub","ref":"x","label":"skipped"}\n`;
  await labels.getByLabel("Import a label file").setInputFiles({ name: "labels.jsonl", mimeType: "text/plain", buffer: Buffer.from(good) });
  await expect(labels.getByText("Imported 0 address labels, 1 transaction label and 0 coin labels.", { exact: false })).toBeVisible();
  await expect(labels.getByText("1 record of another kind skipped", { exact: false })).toBeVisible();
  expect(await rpc<string>(s.alice, "exportlabels")).toContain("From the e2e test");
  // One bad line refuses the whole file, naming the line.
  const bad = `${good}{"type":"addr","ref":"lt1notanaddress","label":"x"}\n`;
  await labels.getByLabel("Import a label file").setInputFiles({ name: "bad.jsonl", mimeType: "text/plain", buffer: Buffer.from(bad) });
  await expect(labels.getByText("line 3:", { exact: false })).toBeVisible();
  await accessible(page);

  // Labels of addresses that are not this wallet's are contacts: shown, and not imported unasked.
  await rpc(s.bob, "unlock", ["bob wallet password", 60]);
  const stranger = await rpc<string>(s.bob, "getnewaddress", []);
  await rpc(s.bob, "lock");
  const contacts = `{"type":"addr","ref":"${s.bob.address}","label":"old"}\n{"type":"addr","ref":"${stranger}","label":"Landlord"}\n`;
  const picker = labels.getByLabel("Import a label file");
  await picker.setInputFiles({ name: "contacts.jsonl", mimeType: "text/plain", buffer: Buffer.from(contacts) });
  const held = labels.getByRole("alert").filter({ hasText: "not this wallet’s" });
  await expect(held).toContainText("2 addresses");
  await expect(held.getByRole("listitem").filter({ hasText: "Landlord" })).toContainText("(new)");
  await expect(held.getByRole("listitem").filter({ hasText: "(now “Bob”)" })).toContainText("old");
  await accessible(page);
  await held.getByRole("button", { name: "Leave them out" }).click();
  await expect(held).toHaveCount(0);
  const book = () => rpc<{ address: string; label: string }[]>(s.alice, "listaddressbook");
  expect((await book()).find((c) => c.address === s.bob.address)?.label).toBe("Bob");
  expect((await book()).some((c) => c.address === stranger)).toBe(false);
  // Asked for, they are imported.
  const one = `{"type":"addr","ref":"${stranger}","label":"Landlord"}\n`;
  await picker.setInputFiles({ name: "one.jsonl", mimeType: "text/plain", buffer: Buffer.from(one) });
  await held.getByRole("button", { name: "Add them to the address book" }).click();
  await expect(labels.getByRole("status").filter({ hasText: "1 added to the address book" })).toBeVisible();
  expect((await book()).find((c) => c.address === stranger)?.label).toBe("Landlord");
});

test("messages: sign with a locked wallet, verify, then the history as CSV and the health card", async () => {
  const address = (await rpc<{ address: string }[]>(s.alice, "listreceiveaddresses"))[0]?.address ?? "";
  await rpc(s.alice, "lock");
  await page.goto("/settings");
  await page.getByRole("link", { name: "Sign or verify a message" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Sign and verify messages" })).toBeVisible();
  const text = "e2e: I hold this address.\nSecond line ✓";
  const sign = page.getByRole("region", { name: "Sign a message", exact: true });
  await sign.getByLabel("Your address").fill(address);
  await sign.getByLabel("Message").fill(text);
  await sign.getByLabel("Wallet password").fill("wrong wrong wrong");
  await sign.getByRole("button", { name: "Sign" }).click();
  await expect(sign.getByText("That password is not right.")).toBeVisible();
  await sign.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await sign.getByRole("button", { name: "Sign" }).click();
  const box = sign.getByLabel("Signature", { exact: true });
  await expect(box).toBeVisible();
  const signature = await box.inputValue();
  expect(await rpc(s.alice, "verifymessage", [address, signature, text])).toBe(true);
  // Unlocked for the one signature only.
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);
  await accessible(page);

  const verify = page.getByRole("region", { name: "Verify a message", exact: true });
  await verify.getByLabel("Address").fill(address);
  await verify.getByLabel("Message").fill(text);
  await verify.getByLabel("Signature").fill(signature);
  await verify.getByRole("button", { name: "Verify" }).click();
  await expect(verify.getByText("Valid. The key of this address signed exactly this message", { exact: false })).toBeVisible();
  await verify.getByLabel("Message").fill(`${text} `);
  await verify.getByRole("button", { name: "Verify" }).click();
  await expect(verify.getByText("Not valid.", { exact: false })).toBeVisible();
  await verify.getByLabel("Signature").fill("AAAA");
  await verify.getByRole("button", { name: "Verify" }).click();
  await expect(verify.getByText("Not a signature this wallet can check", { exact: false })).toBeVisible();
  await accessible(page);

  await page.goto("/history");
  const download = page.waitForEvent("download");
  await page.getByRole("button", { name: "Download as CSV" }).click();
  const file = await download;
  expect(file.suggestedFilename()).toMatch(/^lataris-regtest-transactions-\d{4}-\d{2}-\d{2}\.csv$/);
  const csv = readFileSync(await file.path(), "utf8");
  // A UTF-8 byte order mark first (for spreadsheets), then the service's CSV unchanged.
  expect(csv).toBe(`\uFEFF${await rpc<string>(s.alice, "exporttransactions")}`);
  expect(csv.slice(1).split("\r\n")[0]).toBe("time,txid,kind,amount,fee,confirmations,label,address");

  // The recovery words were checked in Settings above: the health card says when, and what it is.
  await page.goto("/");
  const health = page.getByRole("region", { name: "Wallet health", exact: true });
  await expect(health.getByText("Your recovery words were last checked today.")).toBeVisible();
  await expect(health.getByText("These checks cover only what the wallet can see now.")).toBeVisible();
  await accessible(page);
});

test("recovery card: blank lines for the words, prints alone, and how to test a restore", async () => {
  await page.goto("/settings");
  await page.getByRole("link", { name: "Print a recovery card" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Recovery card" })).toBeVisible();
  const card = page.getByRole("region", { name: "Lataris wallet recovery card", exact: true });
  const expected = await rpc<{ self_test_address: string }>(s.alice, "getrecoverycard");
  await expect(card.getByText(expected.self_test_address)).toBeVisible();
  await expect(card.getByText("regtest", { exact: true })).toBeVisible();
  await expect(card.getByRole("list", { name: "Spaces for the 24 words" }).getByRole("listitem")).toHaveCount(24);
  // R-11: the card never holds the words.
  // (Single words can be ordinary English, "wallet" or "card"; no two of them in a row appear.)
  for (let i = 0; i + 1 < words.length; i++) await expect(card).not.toContainText(`${words[i]} ${words[i + 1]}`);
  await accessible(page);
  await fitsWidth(page);

  // Printed, only the card shows.
  await page.emulateMedia({ media: "print" });
  await expect(card).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" })).toBeHidden();
  await expect(page.getByRole("button", { name: "Print the card" })).toBeHidden();
  await expect(page.getByRole("region", { name: "Test a restore", exact: true })).toBeHidden();
  await page.emulateMedia({ media: "screen" });

  // R-11: the browser takes no words for a restore test (the service refuses it `testrestore`);
  // the page says it runs on the service's computer, with no command line on the page.
  const test = page.getByRole("region", { name: "Test a restore", exact: true });
  await expect(test.getByText("It runs on the computer with your wallet service.", { exact: false })).toBeVisible();
  await expect(test.locator("code, pre")).toHaveCount(0);
  await expect(test.getByRole("textbox")).toHaveCount(0);
  await expect(test.locator("input")).toHaveCount(0);
  await accessible(page);
});

test("move a payment: an animated QR code, and frames pasted in any order", async () => {
  const { pslt } = await rpc<{ pslt: string }>(s.alice, "createpslt", { outputs: { [s.bob.address]: "1.25" }, fee_rate: 2 });
  const { frames } = await rpc<{ frames: string[] }>(s.alice, "encodepsltframes", { pslt, frame_bytes: 60 });
  expect(frames.length).toBeGreaterThan(3);
  await page.goto("/transfer");
  await expect(page.getByRole("heading", { level: 1, name: "Move a payment" })).toBeVisible();

  // A signed payment carries an ML-DSA-65 key and signature per input: several frames of 300 bytes.
  await rpc(s.alice, "unlock", { password: NEW_PASSWORD, timeout: 60 });
  const signed = await rpc<{ pslt: string; complete: boolean }>(s.alice, "signpslt", { pslt });
  await rpc(s.alice, "lock");
  expect(signed.complete).toBe(true);
  const show = page.getByRole("region", { name: "Show a payment", exact: true });
  await show.getByLabel("Payment to show (PSLT, base64)").fill(signed.pslt);
  await show.getByRole("button", { name: "Show as a QR code" }).click();
  await expect(show.getByRole("img", { name: /The payment as an animated QR code, frame \d+ of \d+/ })).toBeVisible();
  await expect(show.getByText(/^Frame \d+ of (\d\d|[2-9])$/)).toBeVisible();
  await show.getByRole("button", { name: "Pause" }).click();
  const at = show.getByText(/^Frame \d+ of \d+$/);
  const before = await at.textContent();
  await show.getByRole("button", { name: "Next frame" }).click();
  await expect(at).not.toHaveText(before ?? "");
  await accessible(page);

  const read = page.getByRole("region", { name: "Read a payment", exact: true });
  const paste = read.getByLabel("Or paste the frames or the PSLT");
  // One frame missing: refused, naming what is missing.
  await paste.fill(frames.slice(1).join("\n"));
  await read.getByRole("button", { name: "Read the payment" }).click();
  await expect(read.getByText("missing", { exact: false })).toBeVisible();
  // Every frame, reversed and with copies: read.
  await paste.fill([...frames].reverse().concat(frames.slice(0, 2)).join("\n"));
  await read.getByRole("button", { name: "Read the payment" }).click();
  const result = page.getByRole("region", { name: "The payment read", exact: true });
  await expect(result.getByText(s.bob.address)).toBeVisible();
  await expect(result.locator(".payment-head").filter({ hasText: "Pays" })).toContainText(`${shownCoins(1_2500_0000, 8)} LTR`);
  await expect(result.locator(".ledger-row").filter({ hasText: "Signed" })).toContainText("Not all inputs yet");
  // The signed PSLT pasted as base64 reads the same, signed.
  await paste.fill(signed.pslt);
  await read.getByRole("button", { name: "Read the payment" }).click();
  await expect(result.locator(".ledger-row").filter({ hasText: "Signed" })).toContainText("All inputs");
  await expect(result.locator(".payment-head").filter({ hasText: "Pays" })).toContainText(`${shownCoins(1_2500_0000, 8)} LTR`);
  await accessible(page);
  await fitsWidth(page);
});

test("move a payment: one made by another wallet shows every output as this wallet judges it", async () => {
  // Bob's payment to Alice, read in Alice's wallet: Bob's change, labelled "change" by its maker,
  // does not pay Alice's wallet. It is listed as leaving, the wallet says why, and nothing is offered.
  const to = await rpc<string>(s.alice, "getreceiveaddress", []);
  const { pslt } = await rpc<{ pslt: string }>(s.bob, "createpslt", { outputs: { [to]: "1.25" }, fee_rate: 2 });
  await page.goto("/transfer");
  const read = page.getByRole("region", { name: "Read a payment", exact: true });
  await read.getByLabel("Or paste the frames or the PSLT").fill(pslt);
  await read.getByRole("button", { name: "Read the payment" }).click();
  const result = page.getByRole("region", { name: "The payment read", exact: true });
  await expect(result.getByRole("alert")).toContainText("labelled change but does not pay this wallet");
  await expect(result.locator(".ledger-row").filter({ hasText: "To this wallet" })).toContainText(`${shownCoins(1_2500_0000, 8)} LTR`);
  await expect(result.locator(".payment-head").filter({ hasText: "Pays" })).toHaveCount(1);
  await expect(result.getByRole("button", { name: "Sign with this wallet" })).toBeDisabled();
  await accessible(page);
});

/** The stand-in camera of the test below: what it set up in the page. */
interface FakeCamera {
  __camera: { grant: () => void; texts: string[]; tracks: MediaStreamTrack[] };
}

test("move a payment: the camera goes off when closed while asking, and a refused set says why", async () => {
  // A camera that waits for permission until the test grants it, and a QR reader that "sees" the
  // texts the test hands it, one per look.
  const cam = await page.context().newPage();
  await cam.addInitScript(() => {
    const pending: (() => void)[] = [];
    const state = {
      texts: [] as string[],
      tracks: [] as MediaStreamTrack[],
      grant: () => {
        for (const f of pending.splice(0)) f();
      },
    };
    (window as unknown as FakeCamera).__camera = state;
    Object.defineProperty(navigator.mediaDevices, "getUserMedia", {
      configurable: true,
      value: () =>
        new Promise<MediaStream>((resolve) => {
          pending.push(() => {
            const canvas = document.createElement("canvas");
            canvas.width = 64;
            canvas.height = 48;
            const ctx = canvas.getContext("2d");
            const paint = () => ctx?.fillRect(0, 0, 64, 48);
            paint();
            window.setInterval(paint, 50);
            const stream = canvas.captureStream(20);
            state.tracks.push(...stream.getTracks());
            resolve(stream);
          });
        }),
    });
    class FakeDetector {
      static getSupportedFormats() {
        return Promise.resolve(["qr_code"]);
      }
      detect() {
        const text = state.texts.shift();
        return Promise.resolve(text ? [{ rawValue: text }] : []);
      }
    }
    (window as unknown as { BarcodeDetector: unknown }).BarcodeDetector = FakeDetector;
  });
  const tracks = () => cam.evaluate(() => (window as unknown as FakeCamera).__camera.tracks.map((t) => t.readyState));
  // A new tab has no session of its own (the CSRF token is kept per tab): it signs in with a link.
  await cam.goto(await loginLink(s.alice));
  await expect(cam.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await skipWithoutFakeCamera(cam);
  await cam.goto("/transfer");
  const read = cam.getByRole("region", { name: "Read a payment", exact: true });

  // Closed while the browser asks for permission, then allowed: the camera does not stay on.
  await read.getByRole("button", { name: "Read with the camera" }).click();
  await read.getByRole("button", { name: "Stop the camera" }).click();
  await cam.evaluate(() => (window as unknown as FakeCamera).__camera.grant());
  await expect.poll(tracks).not.toHaveLength(0);
  await expect.poll(async () => (await tracks()).every((s) => s === "ended")).toBe(true);

  // Every frame read, but the set fails the service's checksum: the reader starts over and says why.
  const { pslt } = await rpc<{ pslt: string }>(s.alice, "createpslt", { outputs: { [s.bob.address]: "0.5" }, fee_rate: 2 });
  const { frames } = await rpc<{ frames: string[] }>(s.alice, "encodepsltframes", { pslt, frame_bytes: 60 });
  const forged = frames.map((f) => f.replace(/^(LTRP\/\d+\/\d+\/)[0-9A-F]{8}\//, (_m, head: string) => `${head}00000000/`));
  expect(forged[0]).toContain("/00000000/");
  await read.getByRole("button", { name: "Read with the camera" }).click();
  await cam.evaluate(() => (window as unknown as FakeCamera).__camera.grant());
  await expect.poll(async () => (await tracks()).filter((s) => s === "live").length).toBe(1);
  await cam.evaluate((t) => (window as unknown as FakeCamera).__camera.texts.push(...t), forged);
  await expect(read.getByText("checksum does not match", { exact: false })).toBeVisible();
  await expect(read.getByText(/^Read \d+ of \d+ frames\.$/)).toHaveCount(0);
  await read.getByRole("button", { name: "Stop the camera" }).click();
  await expect.poll(async () => (await tracks()).every((s) => s === "ended")).toBe(true);
  await cam.close();
});

test("keyboard: the skip link and every main page without a pointer", async () => {
  await page.goto(await loginLink(s.alice));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "Skip to content" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("#main")).toBeFocused();
  // The five groups are in the main navigation; a group's other pages are in the ruled line under it
  // ("Pages under Send"), so the address book is reached from Send's line, by keyboard too.
  const nav = page.getByRole("navigation", { name: "Main" });
  const sub = page.getByRole("navigation", { name: "Pages under Send" });
  const steps: [typeof nav, string][] = [
    [nav, "Send"],
    [sub, "Address book"],
    [nav, "Receive"],
    [nav, "History"],
    [nav, "Settings"],
  ];
  for (const [where, name] of steps) {
    await where.getByRole("link", { name, exact: true }).focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
    await expect(page.locator("#main")).toBeFocused();
  }
});

test("two wallet services in one browser stay signed in side by side", async () => {
  // Browsers send a host's cookies to every port, so each service names its cookie after
  // its port: signing in to carol's service must not sign alice's tab out.
  await page.goto(await loginLink(s.alice));
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  const other = await page.context().newPage();
  await other.goto(await loginLink(s.carol));
  await expect(other.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.reload();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await other.reload();
  await expect(other.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  const names = (await page.context().cookies()).map((c) => c.name).sort();
  expect(names).toEqual([`ltr_wallet_session_${new URL(s.alice.origin).port}`, `ltr_wallet_session_${new URL(s.carol.origin).port}`].sort());
  await other.close();
});

test("savings (regtest only): a lock to receive into, a migration planned, run in batches, cancelled", async () => {
  type Info = {
    available: boolean;
    coins: number;
    migration: { batches_left: number } | null;
    balances: { confirmed_units: number; total_units: number };
  };
  // Two more mature coins, so that the plan can be split.
  const own = await rpc<string>(s.alice, "getnewaddress", []);
  await mine(s, 2, own);
  const tip = await mine(s, 100, s.bob.address);
  await waitFor("alice synced", 30_000, async () =>
    (await rpc<{ synced_height: number }>(s.alice, "getwalletinfo")).synced_height === tip ? true : undefined,
  );
  await rpc(s.alice, "lock");
  await page.goto(await loginLink(s.alice));
  await openPage(page, "Overview", "Savings");
  await expect(
    page.getByRole("heading", { level: 1, name: "Savings", exact: true }),
  ).toBeVisible();
  // No pre-launch notice on the page: the service's notice is not shown.
  await expect(page.getByText("Not for real funds", { exact: false })).toHaveCount(0);
  await expect(page.getByText(/pre-launch|regtest only/i)).toHaveCount(0);
  await expect(stat(page, "Total")).toHaveText(`${shownCoins(0, 8)} LTR`);

  // Receive: the lock, shown as its parts (no address form), the same as the service hands out.
  const receive = page.getByRole("region", { name: "Receive into savings", exact: true });
  const lock = await rpc<{ lock: string; path: string }>(s.alice, "getsavingslock", { kind: "hybrid" });
  await expect(receive.getByText(lock.lock)).toBeVisible();
  await expect(receive.getByText(lock.path)).toBeVisible();
  expect(lock.path).toMatch(/^m\/205'\/1'\/2'\/0'\/\d+'$/);
  await receive.getByLabel("Kind of lock").selectOption("p2slh");
  await expect(receive.getByText("P2SLH (SLH-DSA only), version 3")).toBeVisible();

  // The dry run: a plan in two batches three blocks apart, and nothing moved.
  const move = page.getByRole("region", { name: "Move coins into savings", exact: true });
  await move.getByLabel("Fee rate (unit/vB)").fill("2");
  await move.getByLabel("Batches", { exact: true }).fill("2");
  await move.getByLabel("Blocks between batches").fill("3");
  await move.getByRole("button", { name: "Show the plan (dry run)" }).click();
  const plan = page.getByRole("status", { name: "Migration plan" });
  await expect(plan.getByText(/in 2 batches: .* arrive in hybrid savings for .* in fees; 1 batch now, the rest from block/)).toBeVisible();
  await expect(plan.getByRole("table", { name: "Batches" })).toBeVisible();
  expect((await rpc<Info>(s.alice, "getsavingsinfo")).coins).toBe(0);
  await accessible(page);
  // A field changed after planning puts the plan away: only the plan made from the form as it is can run.
  await move.getByLabel("Blocks between batches").fill("4");
  await expect(plan).toHaveCount(0);
  await expect(move.getByRole("button", { name: /^Move now/ })).toHaveCount(0);
  await move.getByLabel("Blocks between batches").fill("3");
  await move.getByRole("button", { name: "Show the plan (dry run)" }).click();
  await expect(plan.getByText(/in 2 batches: .* arrive in hybrid savings for .* in fees; 1 batch now, the rest from block/)).toBeVisible();

  // The run: the locked wallet is unlocked for it and locked again; the second batch waits.
  await move.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await move.getByRole("button", { name: "Move now (1 batch)" }).click();
  await expect(move.getByText("Sent 1 batch:", { exact: false })).toBeVisible();
  await expect(move.getByText("1 batch is left, due at block", { exact: false }).first()).toBeVisible();
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);
  await mine(s, 1, s.bob.address);
  const info = await waitFor("the savings coin", 30_000, async () => {
    const i = await rpc<Info>(s.alice, "getsavingsinfo");
    return i.balances.confirmed_units > 0 ? i : undefined;
  });
  expect(info.coins).toBe(1);
  await expect(stat(page, "Available")).toHaveText(`${shownCoins(info.balances.confirmed_units, 8)} LTR`);
  await expect(page.getByRole("table", { name: "Savings locks this wallet has handed out, newest first" })).toBeVisible();
  expect(info.migration?.batches_left).toBe(1);

  // Cancelled, the rest stays where it is.
  await move.getByRole("button", { name: "Cancel the migration" }).click();
  await expect(move.getByRole("button", { name: "Cancel the migration" })).toHaveCount(0);
  expect((await rpc<Info>(s.alice, "getsavingsinfo")).migration).toBeNull();
  await accessible(page);

  // Spending it, as the page says: chosen under "Choose coins" on Send, the savings coin counts
  // towards what can be sent, though it is outside the ordinary balance.
  await expect(page.getByText("choose it under “Choose coins” when you send", { exact: false })).toBeVisible();
  const coins = await rpc<{ outpoint: string; kind: string; amount_units: number }[]>(s.alice, "listunspent");
  const savingsCoin = coins.find((c) => c.kind === "hybrid");
  expect(savingsCoin?.amount_units).toBe(info.balances.confirmed_units);
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Send" }).click();
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByText("Choose coins", { exact: true }).click();
  const panel = page.getByRole("group", { name: "Coins to spend" });
  const row = panel.locator("li.coin").filter({ hasText: "savings (hybrid)" });
  await expect(row).toHaveCount(1);
  await row.getByRole("checkbox").check();
  await expect(page.getByText("The chosen coins hold:", { exact: false })).toContainText(
    `${shownCoins(info.balances.confirmed_units)} LTR`,
  );
  // More than the coin holds is refused here, before the wallet is asked.
  const over = info.balances.confirmed_units + 100_000_000;
  await page.getByLabel("Amount (LTR)").fill(`${Math.floor(over / 1e8)}.${String(over % 1e8).padStart(8, "0")}`);
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("That is more than the chosen coins hold.")).toBeVisible();
  await page.getByLabel("Amount (LTR)").fill("1");
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.locator(".ledger-row").filter({ hasText: "Coins spent" })).toContainText("1 input (chosen by you)");
  await page.getByRole("button", { name: "Change something" }).click();
});

test("vaults (regtest): a locked vault waits for its block; a recovery vault's sheet, imported by the owner's restored wallet; the recovery key claims after the delay", async ({ browser }) => {
  const NOTICE_BOX = "I understand that coins in a vault could not be rescued if ML-DSA-65 were broken";
  type Vault = { id: string; kind: string; role: string; state: string; label: string; sheet_available: boolean; pending_spends: string[] };
  type Info = { available: boolean; tip: number; vaults: Vault[] };
  const vaultsOf = async (w: typeof s.alice) => (await rpc<Info>(w, "getvaultinfo")).vaults;
  await rpc(s.alice, "lock");
  await page.goto(await loginLink(s.alice));
  await openPage(page, "Overview", "Vaults");
  await expect(page.getByRole("heading", { level: 1, name: "Vaults", exact: true })).toBeVisible();
  await expect(page.getByText("This wallet has no vaults yet.")).toBeVisible();
  const create = page.getByRole("region", { name: "New vault", exact: true });

  // A locked vault, three blocks ahead: the dry run moves nothing, the warning must be acknowledged,
  // and the locked wallet is unlocked for the funding only.
  const { tip } = await rpc<Info>(s.alice, "getvaultinfo");
  await create.getByLabel("Amount (LTR)").fill("1");
  await create.getByLabel("Unlock", { exact: true }).selectOption("height");
  await create.getByLabel("Unlock height").fill(String(tip + 3));
  await create.getByLabel("Name (optional)").fill("Holiday");
  await create.getByLabel("Fee rate (unit/vB)").fill("2");
  await create.getByRole("button", { name: "Check (dry run)" }).click();
  await expect(create.getByText("Once this is sent, nobody can spend these coins before the unlock block", { exact: false })).toBeVisible();
  expect(await vaultsOf(s.alice)).toHaveLength(0);
  await accessible(page);
  const make = create.getByRole("button", { name: "Make the vault" });
  await expect(make).toBeDisabled();
  await create.getByLabel("I understand", { exact: true }).check();
  await create.getByLabel("Wallet password").fill(NEW_PASSWORD);
  // The notice about vault keys has a box of its own: without it no vault is made.
  await expect(create.getByText("It does not cover vault keys yet", { exact: false })).toBeVisible();
  await expect(make).toBeDisabled();
  await create.getByLabel(NOTICE_BOX, { exact: true }).check();
  await make.click();
  await expect(create.getByText("The vault is made and its funding sent:", { exact: false })).toBeVisible();
  expect((await rpc<{ locked: boolean }>(s.alice, "getwalletinfo")).locked).toBe(true);
  await mine(s, 1, s.bob.address);
  const holiday = page.getByRole("region", { name: "Holiday", exact: true });
  await expect(holiday.getByText("Locked", { exact: true })).toBeVisible();
  await expect(holiday.getByRole("button", { name: "Close the vault" })).toHaveCount(0);
  await mine(s, 2, s.bob.address);
  await expect(holiday.getByText("Unlocked", { exact: true })).toBeVisible();
  await holiday.getByRole("button", { name: "Close the vault" }).click();
  await expect(holiday.getByText("Arrives", { exact: true })).toBeVisible();
  await holiday.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await holiday.getByRole("button", { name: "Close the vault" }).last().click();
  await expect(holiday.getByText("Sent:", { exact: false })).toBeVisible();
  // Until a block takes it, the same button sends it again at a higher fee, and the plan says so.
  const waiting = async () => (await vaultsOf(s.alice)).flatMap((v) => v.pending_spends);
  const [first] = await waiting();
  await expect(holiday.getByText("Pending", { exact: true })).toBeVisible();
  await holiday.getByRole("button", { name: "Close the vault" }).click();
  await expect(holiday.getByText("This takes the place of the payment out of this vault", { exact: false })).toBeVisible();
  await holiday.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await holiday.getByRole("button", { name: "Close the vault" }).last().click();
  await expect(holiday.getByText("Sent:", { exact: false })).toBeVisible();
  const [second, ...none] = await waiting();
  expect(none).toEqual([]);
  expect(second).not.toBe(first);
  await mine(s, 1, s.bob.address);
  await expect(holiday.getByText("Closed", { exact: true })).toBeVisible();

  // This wallet's own recovery key is given only once the same notice is confirmed.
  const own = page.getByRole("region", { name: "Your recovery key", exact: true });
  await own.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await expect(own.getByRole("button", { name: "Show my recovery key" })).toBeDisabled();
  await own.getByLabel(NOTICE_BOX, { exact: true }).check();
  await own.getByRole("button", { name: "Show my recovery key" }).click();
  await expect(own.getByText("Recovery key fingerprint", { exact: true })).toBeVisible();
  await expect(own.getByLabel(NOTICE_BOX, { exact: true })).toHaveCount(0);

  // A recovery vault named for Bob's recovery key, five blocks without movement.
  await rpc(s.bob, "unlock", { password: "bob wallet password", timeout: 600 });
  const bobKey = await rpc<{ key: string; fingerprint: string }>(s.bob, "getvaultrecoverykey", {});
  await create.getByLabel("Kind", { exact: true }).selectOption("recovery");
  await create.getByLabel("Amount (LTR)").fill("2");
  await create.getByLabel("Blocks without movement").fill("5");
  const terms = create.getByText(/^The recovery key can claim after 5 blocks without movement \(about \d+ minutes\)$/);
  await expect(terms).toHaveCount(1);
  await create.getByLabel("Recovery key", { exact: true }).fill(bobKey.key);
  await create.getByLabel("Name (optional)").fill("For Bob");
  await create.getByLabel("Fee rate (unit/vB)").fill("2");
  await create.getByRole("button", { name: "Check (dry run)" }).click();
  await expect(create.getByText("without the sheet, the recovery key cannot find the vault", { exact: false })).toBeVisible();
  await expect(create.getByText(bobKey.fingerprint, { exact: true })).toBeVisible();
  // The terms in words under the form, and again in what is confirmed.
  await expect(terms).toHaveCount(2);
  await create.getByLabel("I understand", { exact: true }).check();
  await create.getByLabel(NOTICE_BOX, { exact: true }).check();
  await create.getByLabel("Wallet password").fill(NEW_PASSWORD);
  await create.getByRole("button", { name: "Make the vault" }).click();
  // Until the sheet is saved or printed, nothing else on the page is offered; the service wrote a copy too.
  await expect(create.getByText("Save or print the recovery sheet before you go on.", { exact: false })).toBeVisible();
  await expect(create.getByText("A copy of the sheet was written to", { exact: false })).toBeVisible();
  await expect(page.getByRole("region", { name: "Import a recovery sheet", exact: true })).toHaveCount(0);
  await expect(page.getByRole("region", { name: "Holiday", exact: true })).toHaveCount(0);
  await expect(create.getByRole("button", { name: "Check (dry run)" })).toHaveCount(0);
  const download = page.waitForEvent("download");
  await create.getByRole("button", { name: "Save the sheet" }).click();
  const file = await download;
  await expect(create.getByText("Save or print the recovery sheet now.")).toBeVisible();
  await expect(page.getByRole("region", { name: "Import a recovery sheet", exact: true })).toBeVisible();
  expect(file.suggestedFilename()).toMatch(/^lataris-vault-regtest-[0-9a-f]{64}\.json$/);
  const sheetText = readFileSync(await file.path(), "utf8");
  expect((JSON.parse(sheetText) as { format: string }).format).toBe("lataris-vault-sheet");
  await mine(s, 1, s.bob.address);
  const forBob = page.getByRole("region", { name: "For Bob", exact: true });
  await expect(forBob.getByText("Active", { exact: true })).toBeVisible();
  await expect(forBob.getByRole("button", { name: "Renew" })).toBeVisible();
  await accessible(page);
  const id = (await vaultsOf(s.alice)).find((v) => v.label === "For Bob")?.id ?? "";

  // The owner's wallet restored from the same words (carol) takes the sheet in, as the owner.
  const context = await newContext(browser, { baseURL: s.carol.origin });
  const restored = await context.newPage();
  await restored.goto(await loginLink(s.carol));
  await openPage(restored, "Overview", "Vaults");
  // Found from the words, without the sheet: the page says what that means.
  const noSheet = restored.getByText("This wallet does not have this vault's recovery sheet.", { exact: false });
  await expect(noSheet).toBeVisible();
  const importer = restored.getByRole("region", { name: "Import a recovery sheet", exact: true });
  await importer.getByLabel("Or paste the sheet").fill(sheetText);
  if ((await rpc<{ locked: boolean }>(s.carol, "getwalletinfo")).locked) await importer.getByLabel("Wallet password").fill("carol's restore password");
  await importer.getByRole("button", { name: "Import", exact: true }).click();
  await expect(importer.getByText("The vault is imported. This wallet takes part as: Owner.")).toBeVisible();
  await expect(noSheet).toHaveCount(0);
  const carolVault = await waitFor("the vault in the restored wallet", 30_000, async () => {
    const v = (await vaultsOf(s.carol)).find((x) => x.id === id);
    return v?.state === "active" ? v : undefined;
  });
  expect(carolVault.role).toBe("owner");
  await context.close();

  // Bob, holding the recovery key, takes the sheet in and claims once the coins have not moved for five blocks.
  await rpc(s.bob, "importvaultsheet", { sheet: sheetText });
  await waitFor("bob sees the vault's coin", 30_000, async () => ((await vaultsOf(s.bob)).find((v) => v.id === id)?.state === "waiting" ? true : undefined));
  await expect(rpc(s.bob, "spendvault", { vault: id, action: "claim", fee_rate: 2, dry_run: false })).rejects.toThrow(/from block/);
  await mine(s, 4, s.bob.address);
  await expect(forBob.getByText("The recovery key can claim this vault now", { exact: false })).toBeVisible();
  await waitFor("bob can claim", 30_000, async () => ((await vaultsOf(s.bob)).find((v) => v.id === id)?.state === "claimable" ? true : undefined));
  await rpc(s.bob, "spendvault", { vault: id, action: "claim", fee_rate: 2, dry_run: false });
  // The owner is told while the claim waits for a block, and afterwards how the vault ended.
  await expect(forBob.getByText("The holder of the recovery key is taking the coins of this vault.", { exact: false })).toBeVisible({ timeout: 30_000 });
  await expect(forBob.getByRole("button", { name: "Renew" })).toBeVisible();
  await mine(s, 1, s.bob.address);
  await expect(forBob.getByText("Claimed with the recovery key", { exact: true })).toBeVisible();
});
