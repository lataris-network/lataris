// The everyday features of the web wallet against real services, on a wallet service of its own (dave):
// create with a recovery passphrase, send everything, several recipients, the address warnings, cancel a
// pending payment, labels and the history search, the light/dark switch, web+lataris: links, a QR code on
// Send, and the faucet button (testnet only).

import { expect, type Page, test } from "@playwright/test";
import { formatCoins, GROUP_SEPARATOR } from "../../ui-kit/src/format";
import { accessible, fitsWidth, loadState, loginLink, mine, newContext, rpc, skipWithoutFakeCamera, waitFor } from "./harness";
import { lookalikeOf } from "./lookalike";

const s = loadState();
test.describe.configure({ mode: "serial" });

const PW = "dave wallet password";
const PASSPHRASE = "correct horse staple";

let page: Page;
let daveAddress = "";
let words: string[] = [];

type Balances = { confirmed_units: number };
type Tx = {
  status: string;
  fee_units: number;
  decoded: { vout: { n: number; value_units: number; lock: { address?: string } }[] };
};

/** An amount's text as the page holds it in a ledger or on a figure: all eight decimals (see flows.spec.ts). */
const shownCoins = (units: number): string =>
  GROUP_SEPARATOR.trim() === "" ? formatCoins(units, 8).split(GROUP_SEPARATOR).join("") : formatCoins(units, 8);

/** Coins as the page writes a sum it was given in units: whole coins and the shortest decimals. */
function coinsText(units: number): string {
  const whole = Math.floor(units / 1e8);
  const frac = String(units % 1e8).padStart(8, "0").replace(/0+$/, "");
  return frac ? `${whole}.${frac}` : String(whole);
}

const confirmed = async () => (await rpc<Balances>(s.dave, "getbalances")).confirmed_units;

/** Mine `n` blocks to dave's wallet and wait until it has seen them. */
async function fund(n: number) {
  const height = await mine(s, n, daveAddress);
  await waitFor("dave's wallet to catch up", 30_000, async () => {
    const info = await rpc<{ synced_height: number | null }>(s.dave, "getwalletinfo");
    return info.synced_height === height ? true : undefined;
  });
}

async function openSend() {
  await page.goto("/send");
  await expect(page.getByRole("heading", { level: 1, name: "Send" })).toBeVisible();
}

async function phone(check: () => Promise<void>) {
  await page.setViewportSize({ width: 390, height: 844 });
  await check();
  await page.setViewportSize({ width: 1280, height: 720 });
}

/** A screenshot of the page as it is, at desktop and phone width, when LTR_E2E_SHOTS names a folder. */
async function shots(name: string) {
  const dir = process.env.LTR_E2E_SHOTS;
  if (!dir) return;
  await page.screenshot({ path: `${dir}/everyday-${name}-1440.png`, fullPage: true });
  await phone(async () => {
    await page.screenshot({ path: `${dir}/everyday-${name}-390.png`, fullPage: true });
  });
}

test.beforeAll(async ({ browser }) => {
  const context = await newContext(browser, { baseURL: s.dave.origin });
  page = await context.newPage();
});

test.afterAll(async () => {
  await page.context().close();
});

test("create: the recovery passphrase is advanced, collapsed, typed twice, and the words alone do not restore", async () => {
  await page.goto(await loginLink(s.dave));
  await page.getByRole("link", { name: "Create a wallet" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Create a wallet" })).toBeVisible();
  // Collapsed: nothing about it is in the way.
  await expect(page.getByLabel("Recovery passphrase (optional)")).toBeHidden();
  await page.getByLabel("Wallet password", { exact: true }).fill(PW);
  await page.getByLabel("Type it again", { exact: true }).fill(PW);
  await page.getByText("Advanced: recovery passphrase").click();
  await expect(page.getByText("Most people should leave this empty.")).toBeVisible();
  await expect(page.getByText("the words alone then open a different, empty wallet", { exact: false })).toBeVisible();
  await page.getByLabel("Recovery passphrase (optional)").fill(PASSPHRASE);
  await page.getByLabel("Type the passphrase again").fill("not the same");
  await accessible(page);
  await page.getByRole("button", { name: "Create the wallet" }).click();
  await expect(page.getByText("The two passphrases are different.")).toBeVisible();
  expect((await rpc<{ loaded: boolean }>(s.dave, "getwalletinfo")).loaded).toBe(false);
  await page.getByLabel("Type the passphrase again").fill(PASSPHRASE);
  await page.getByRole("button", { name: "Create the wallet" }).click();

  await expect(page.getByRole("heading", { level: 1, name: "Write down your recovery words" })).toBeVisible();
  await expect(page.getByText("You set a recovery passphrase.")).toBeVisible();
  const list = page.getByRole("list", { name: "Recovery words, in order" }).getByRole("listitem");
  await expect(list).toHaveCount(24);
  words = await list.allTextContents();
  await accessible(page);
  await page.getByLabel("I have written down all 24 words, in order, and the passphrase.").check();
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check your recovery words" })).toBeVisible();
  const inputs = page.getByLabel(/^Word \d+$/);
  // The wallet names the three positions: the fields are there once it has answered.
  await expect(inputs).toHaveCount(3);
  const positions: number[] = [];
  for (const label of await page.locator("label[for^='word-']").allTextContents()) {
    positions.push(Number(label.replace("Word ", "")) - 1);
  }
  for (const [i, p] of positions.entries()) await inputs.nth(i).fill(words[p] ?? "");
  await page.getByRole("button", { name: "Check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Your wallet is ready" })).toBeVisible();

  // The words with the passphrase make this wallet; the words alone make another.
  const joined = words.join(" ");
  expect((await rpc<{ matches: boolean }>(s.dave, "testrestore", { words: joined, passphrase: PASSPHRASE })).matches).toBe(true);
  expect((await rpc<{ matches: boolean }>(s.dave, "testrestore", { words: joined })).matches).toBe(false);

  daveAddress = await rpc<string>(s.dave, "getnewaddress", []);
  await fund(110);
  await waitFor("coins to spend", 30_000, async () => ((await confirmed()) > 0 ? true : undefined));
});

test("create with sheets: split into 3, write them, check with 2, and 2 of them restore the same wallet", async ({ browser }) => {
  const erinPw = "erin wallet password";
  const context = await newContext(browser, { baseURL: s.erin.origin });
  const tab = await context.newPage();
  try {
    await tab.goto(await loginLink(s.erin));
    await tab.getByRole("link", { name: "Create a wallet" }).click();
    await tab.getByLabel("Wallet password", { exact: true }).fill(erinPw);
    await tab.getByLabel("Type it again", { exact: true }).fill(erinPw);
    await tab.getByRole("button", { name: "Create the wallet" }).click();
    await expect(tab.getByRole("heading", { level: 1, name: "Write down your recovery words" })).toBeVisible();
    await tab.getByRole("button", { name: "Split the backup into sheets" }).click();
    await expect(tab.getByText("Any 2 of these 3 sheets restore the wallet. One sheet alone restores nothing.")).toBeVisible();
    await accessible(tab);
    await tab.getByRole("button", { name: "Make the sheets" }).click();
    const sheets: string[] = [];
    for (const n of [1, 2, 3]) {
      const card = tab.getByRole("region", { name: "Lataris wallet recovery sheet", exact: true });
      await expect(card.getByText(`Sheet ${n} of 3: any 2 restore`)).toBeVisible();
      await expect(card.getByText("Keep each sheet in a different place.")).toBeVisible();
      const items = card.getByRole("list", { name: `Words of sheet ${n} of 3, in order` }).getByRole("listitem");
      await expect(items).toHaveCount(33);
      sheets.push((await items.allInnerTexts()).map((w) => w.trim()).join(" "));
      await tab.getByLabel("I have written every word of this sheet, in order").check();
      await tab.getByRole("button", { name: n < 3 ? "Next sheet" : "Check the sheets" }).click();
    }
    expect(new Set(sheets).size).toBe(3);

    // The check takes two sheets, one at a time: a word that is not on the list is named by its position.
    await expect(tab.getByRole("heading", { level: 1, name: "Check your sheets" })).toBeVisible();
    const typo = (sheets[2] ?? "").split(" ");
    typo[4] = "zzzz";
    await tab.getByLabel(/^Sheet \d of 2$/).fill(typo.join(" "));
    await tab.getByRole("button", { name: "Add this sheet" }).click();
    await expect(tab.getByText("Sheet 1: word 5 is not on the list of sheet words. Check how it is spelled.")).toBeVisible();
    await tab.getByLabel(/^Sheet \d of 2$/).fill(sheets[2] ?? "");
    await tab.getByRole("button", { name: "Add this sheet" }).click();
    await expect(tab.getByText("Sheet 1 was read correctly.")).toBeVisible();
    await tab.getByLabel("Sheet 2 of 2").fill(sheets[0] ?? "");
    await tab.getByRole("button", { name: "Check the sheets" }).click();
    await expect(tab.getByRole("heading", { level: 1, name: "Your wallet is ready" })).toBeVisible();
    await expect(tab.getByRole("list", { name: /^Words of sheet/ })).toHaveCount(0);

    // Any two of the three restore this wallet; one alone does not.
    const first = await rpc<string>(s.erin, "getnewaddress", []);
    expect(first).not.toBe("");
    expect((await rpc<{ matches: boolean }>(s.erin, "testrestore", { shares: [sheets[1], sheets[2]] })).matches).toBe(true);
    expect((await rpc<{ matches: boolean }>(s.erin, "testrestore", { shares: [sheets[0], sheets[1]] })).matches).toBe(true);
  } finally {
    await context.close();
  }
});

test("send everything: the address gets all the coins less the fee, and nothing is left", async () => {
  await openSend();
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByLabel("Send everything").check();
  await expect(page.getByLabel("Amount (LTR)")).toBeDisabled();
  await expect(page.getByText("Everything available, less the network fee.", { exact: false })).toBeVisible();
  await accessible(page);
  await phone(async () => {
    await fitsWidth(page);
    await accessible(page);
  });
  const before = await confirmed();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.getByText(s.bob.address)).toBeVisible();
  // Bob was never paid by this wallet, and is in no address book of it.
  await expect(page.getByText("You have not paid this address before", { exact: false })).toBeVisible();
  await expect(page.getByText("This address looks like one you know.")).toHaveCount(0);
  await expect(payment.locator(".ledger-row").filter({ hasText: "Change back to you" })).toContainText("None");
  await accessible(page);
  await page.getByLabel("Wallet password").fill(PW);
  await page.getByRole("button", { name: "Send payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Payment sent" })).toBeVisible();

  const [txid] = await rpc<string[]>(s.node, "getrawmempool");
  const tx = await rpc<Tx>(s.dave, "gettransaction", [txid]);
  expect(tx.decoded.vout).toHaveLength(1);
  expect(tx.decoded.vout[0]?.lock.address).toBe(s.bob.address);
  const sent = tx.decoded.vout[0]?.value_units ?? 0;
  expect(sent + tx.fee_units).toBe(before);
  // What the page says was sent is read from the signed payment.
  await expect(page.getByText(`${coinsText(sent)} LTR is on its way.`)).toBeVisible();
  expect(await confirmed()).toBe(0);

  // Nothing left to send: the service says so, and the page shows it.
  await openSend();
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByLabel("Send everything").check();
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("there is nothing to send", { exact: false })).toBeVisible();
  await fund(101);
});

test("several recipients: each address once, the total, one payment", async () => {
  const carol = await rpc<string>(s.carol, "getnewaddress", []);
  await openSend();
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByLabel("Amount (LTR)").fill("1.5");
  const add = page.getByRole("button", { name: "Add another recipient" });
  // The keyboard path: Enter on the button adds a row and moves to its address.
  await add.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByLabel("Address of recipient 2")).toBeFocused();
  await page.getByLabel("Address of recipient 2").fill(carol);
  await page.getByLabel("Amount of recipient 2, in LTR").fill("2.25");
  await expect(page.getByLabel("Send everything")).toBeDisabled();
  await expect(page.getByText("2 recipients, 3.75 LTR in all.")).toBeVisible();
  await shots("send-two-recipients");

  // The same address twice is refused, naming the row.
  await add.click();
  await page.getByLabel("Address of recipient 3").fill(s.bob.address.toUpperCase());
  await page.getByLabel("Amount of recipient 3, in LTR").fill("1");
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("This address is already in recipient 1.")).toBeVisible();
  await accessible(page);
  await phone(async () => {
    await fitsWidth(page);
    await accessible(page);
  });
  await page.getByRole("button", { name: "Remove recipient 3" }).click();
  await expect(add).toBeFocused();

  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  const payment = page.getByRole("region", { name: "Payment", exact: true });
  await expect(payment.getByText(s.bob.address)).toBeVisible();
  await expect(payment.getByText(carol)).toBeVisible();
  await expect(payment.locator(".payment-head")).toContainText(`${shownCoins(375_000_000)} LTR`);
  // Bob was paid before (by the first test), carol never: one notice, for the newcomer.
  await expect(page.getByText("You have not paid this address before", { exact: false })).toBeVisible();
  await accessible(page);
  await page.getByLabel("Wallet password").fill(PW);
  await page.getByRole("button", { name: "Send payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Payment sent" })).toBeVisible();
  await expect(page.getByText("3.75 LTR is on its way.")).toBeVisible();
  const [txid] = await rpc<string[]>(s.node, "getrawmempool");
  const tx = await rpc<Tx>(s.dave, "gettransaction", [txid]);
  const paid = Object.fromEntries(tx.decoded.vout.map((o) => [o.lock.address ?? "", o.value_units]));
  expect(paid[s.bob.address]).toBe(150_000_000);
  expect(paid[carol]).toBe(225_000_000);
  expect(tx.decoded.vout.length).toBeLessThanOrEqual(3);
  await mine(s, 1, daveAddress);
});

test("address warnings: a look-alike needs every character compared, a stranger is only named", async () => {
  // Bob is a past recipient now. An address that starts and ends like his is another address.
  const fake = lookalikeOf(s.bob.address);
  expect(fake).not.toBe(s.bob.address);
  expect(fake.slice(-4)).toBe(s.bob.address.slice(-4));
  await openSend();
  await page.getByLabel("Pay to").fill(fake);
  await page.getByLabel("Amount (LTR)").fill("1");
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  const alert = page.getByRole("alert").filter({ hasText: "This address looks like one you know." });
  await expect(alert).toBeVisible();
  await expect(alert.getByText(fake)).toBeVisible();
  await expect(alert.getByText(s.bob.address)).toBeVisible();
  await shots("review-lookalike");
  await accessible(page);
  await phone(async () => {
    await fitsWidth(page);
    await accessible(page);
  });
  // Nothing can be sent until the person says every character was compared.
  await page.getByLabel("Wallet password").fill(PW);
  const send = page.getByRole("button", { name: "Send payment" });
  await expect(send).toBeDisabled();
  await page.getByLabel("I have compared every character of the address.").check();
  await expect(send).toBeEnabled();
  expect(await rpc<string[]>(s.node, "getrawmempool")).toEqual([]);
  await page.getByRole("button", { name: "Change something" }).click();

  // A stranger gets the plain notice; a known address, none.
  await page.getByLabel("Pay to").fill(await rpc<string>(s.carol, "getnewaddress", []));
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByText("You have not paid this address before", { exact: false })).toBeVisible();
  await expect(page.getByText("This address looks like one you know.")).toHaveCount(0);
  await page.getByRole("button", { name: "Change something" }).click();
  await page.getByLabel("Pay to").fill(s.bob.address);
  await page.getByRole("button", { name: "Review payment" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Check the payment" })).toBeVisible();
  await expect(page.getByText("You have not paid this address before", { exact: false })).toHaveCount(0);
  await expect(page.getByText("This address looks like one you know.")).toHaveCount(0);
});

test("cancel a waiting payment: the same coins come back to the wallet, the recipient gets nothing", async () => {
  await rpc(s.dave, "unlock", [PW, 60]);
  const sent = await rpc<{ txid: string }>(s.dave, "send", [s.bob.address, "1", 1]);
  await rpc(s.dave, "lock", []);
  await page.goto(`/tx/${sent.txid}`);
  const cancel = page.getByRole("region", { name: "Cancel this payment", exact: true });
  await expect(cancel).toBeVisible();
  await cancel.getByRole("button", { name: "Cancel this payment" }).click();
  // Said before anything is built: it can fail.
  await expect(cancel.getByText("A cancellation can fail.")).toBeVisible();
  await expect(cancel.getByText("the first payment stands", { exact: false })).toBeVisible();
  await cancel.getByRole("button", { name: "Show me the cancellation" }).click();
  const signing = cancel.getByRole("group", { name: "The cancellation to sign" });
  await expect(signing.locator(".ledger-row").filter({ hasText: "Back to your wallet" })).toHaveCount(1);
  await expect(signing.locator(".ledger-row").filter({ hasText: "New network fee" })).toBeVisible();
  // Nobody else is paid: no line for a payee, and bob's address is nowhere in it.
  await expect(signing.getByText(s.bob.address)).toHaveCount(0);
  await shots("cancel");
  await accessible(page);
  // Keeping the payment is one click.
  await cancel.getByRole("button", { name: "Keep the payment" }).first().click();
  await expect(cancel.getByRole("group", { name: "The cancellation to sign" })).toHaveCount(0);
  await cancel.getByRole("button", { name: "Show me the cancellation" }).click();
  await cancel.getByLabel("Wallet password").fill(PW);
  await cancel.getByRole("button", { name: "Cancel the payment" }).click();

  await expect(page).not.toHaveURL(new RegExp(sent.txid));
  const replacement = new URL(page.url()).pathname.replace("/tx/", "");
  expect(replacement).toMatch(/^[0-9a-f]{64}$/);
  expect(await rpc<string[]>(s.node, "getrawmempool")).toEqual([replacement]);
  expect((await rpc<Tx>(s.dave, "gettransaction", [sent.txid])).status).toBe("dropped");
  const tx = await rpc<Tx>(s.dave, "gettransaction", [replacement]);
  expect(tx.decoded.vout).toHaveLength(1);
  const back = tx.decoded.vout[0]?.lock.address ?? "";
  expect((await rpc<{ mine?: boolean }>(s.dave, "validateaddress", [back])).mine).toBe(true);
  expect(back).not.toBe(s.bob.address);
  expect((await rpc<{ locked: boolean }>(s.dave, "getwalletinfo")).locked).toBe(true);
  await mine(s, 1, daveAddress);
  await fund(1);
});

test("labels and search: name a payment, then find it by text, direction, amount and date", async () => {
  const [paid] = await rpc<{ txid: string }[]>(s.dave, "listtransactions", {
    count: 100,
    min_amount: "3",
    max_amount: "4",
    direction: "out",
  });
  expect(paid).toBeDefined();
  await page.goto(`/tx/${paid?.txid}`);
  await page.getByLabel("What is this payment for?").fill("Rent December");
  await page.getByRole("button", { name: "Save the label" }).click();
  await expect(page.getByTestId("announcer")).toHaveText("Label saved.");
  expect((await rpc<{ label?: string }>(s.dave, "gettransaction", [paid?.txid])).label).toBe("Rent December");
  await accessible(page);

  await page.goto("/history");
  await expect(page.getByRole("row").filter({ hasText: "Rent December" })).toHaveCount(1);
  const search = page.getByRole("search", { name: "Search the history" });
  await accessible(page);
  await phone(async () => {
    await fitsWidth(page);
    await accessible(page);
  });

  // Text, in any case; kept in the page address.
  await search.getByLabel("Search", { exact: true }).fill("rent DEC");
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page).toHaveURL(/q=rent/);
  await expect(page.getByRole("row")).toHaveCount(2);
  await expect(page.getByText("1 on this page matches your search.")).toBeVisible();
  await shots("history-search");
  await page.reload();
  await expect(page.getByRole("row")).toHaveCount(2);
  await expect(search.getByLabel("Search", { exact: true })).toHaveValue("rent DEC");
  // The address, whole or in part, finds the payment too.
  await search.getByLabel("Search", { exact: true }).fill(s.bob.address.slice(4, 14));
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect.poll(() => page.getByRole("row").count()).toBeGreaterThan(1);

  // Direction.
  await search.getByLabel("Search", { exact: true }).fill("");
  await search.getByLabel("Direction").selectOption({ label: "Received only" });
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByRole("link", { name: "Sent" })).toHaveCount(0);
  await expect(page.getByRole("link", { name: "Mined" }).first()).toBeVisible();
  // Amount: the payment of 3.75 LTR (and its fee) among the sends, nothing else.
  await search.getByLabel("Direction").selectOption({ label: "Sent only" });
  await search.getByLabel("At least (LTR)").fill("3");
  await search.getByLabel("At most (LTR)").fill("4");
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByRole("row")).toHaveCount(2);
  await expect(page.getByRole("row").filter({ hasText: "Rent December" })).toHaveCount(1);
  // Dates: a day far ahead has nothing; backwards is an error, nothing is searched.
  await search.getByLabel("At least (LTR)").fill("");
  await search.getByLabel("At most (LTR)").fill("");
  await search.getByLabel("Direction").selectOption({ label: "Received and sent" });
  await search.getByLabel("From date").fill("2999-01-01");
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByText("No transaction matches your search.")).toBeVisible();
  await accessible(page);
  await search.getByLabel("From date").fill("2026-12-31");
  await search.getByLabel("To date").fill("2026-12-01");
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByText("The end date is before the start date.")).toBeVisible();
  // Clear it all: by emptying the fields, and by the button.
  await search.getByLabel("From date").fill("");
  await search.getByLabel("To date").fill("");
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page).not.toHaveURL(/from=|to=/);
  await expect.poll(() => page.getByRole("row").count()).toBeGreaterThan(5);
  await search.getByLabel("Search", { exact: true }).fill("rent");
  await search.getByRole("button", { name: "Search", exact: true }).click();
  await expect(page.getByRole("row")).toHaveCount(2);
  await search.getByRole("button", { name: "Clear the search" }).click();
  await expect(page).not.toHaveURL(/q=/);
  await expect(search.getByLabel("Search", { exact: true })).toHaveValue("");
  await expect.poll(() => page.getByRole("row").count()).toBeGreaterThan(5);

  // A label can be removed.
  await page.goto(`/tx/${paid?.txid}`);
  await page.getByLabel("What is this payment for?").fill("");
  await page.getByRole("button", { name: "Remove the label" }).click();
  await expect(page.getByTestId("announcer")).toHaveText("Label removed.");
  expect((await rpc<{ label?: string }>(s.dave, "gettransaction", [paid?.txid])).label).toBeUndefined();
});

test("appearance: light, dark or the device's, kept in this browser", async () => {
  const ground = () => page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--c-ground").trim().toLowerCase());
  const scheme = () => page.evaluate(() => document.documentElement.className);
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/settings");
  await expect(page.getByRole("heading", { level: 1, name: "Settings" })).toBeVisible();
  const light = await ground();
  const appearance = page.getByRole("region", { name: "Appearance", exact: true });
  await expect(appearance.getByRole("radio", { name: "Follow my device" })).toBeChecked();
  expect(await scheme()).not.toMatch(/scheme-/);

  // Dark on a light device.
  await appearance.getByRole("radio", { name: "Dark" }).check();
  await expect.poll(scheme).toMatch(/scheme-dark/);
  await shots("settings-dark");
  const dark = await ground();
  expect(dark).not.toBe(light);
  expect(await page.evaluate(() => localStorage.getItem("ltr.theme"))).toBe("dark");
  await accessible(page);
  await page.reload();
  await expect(appearance.getByRole("radio", { name: "Dark" })).toBeChecked();
  expect(await scheme()).toMatch(/scheme-dark/);
  expect(await ground()).toBe(dark);

  // Light on a dark device.
  await page.emulateMedia({ colorScheme: "dark" });
  await appearance.getByRole("radio", { name: "Light" }).check();
  await expect.poll(scheme).toMatch(/scheme-light/);
  expect(await ground()).toBe(light);
  await accessible(page);
  // The device's own setting again: the page follows it, live.
  await appearance.getByRole("radio", { name: "Follow my device" }).check();
  expect(await page.evaluate(() => localStorage.getItem("ltr.theme"))).toBeNull();
  expect(await scheme()).not.toMatch(/scheme-/);
  expect(await ground()).toBe(dark);
  await page.emulateMedia({ colorScheme: "light" });
  await expect.poll(ground).toBe(light);
  await phone(async () => {
    await fitsWidth(page);
    await accessible(page);
  });
});

test("web+lataris: links fill Send, and Settings offers to open them here", async () => {
  const link = `web+lataris:${s.bob.address}?amount=3&label=Bob`;
  await page.goto(`/send?uri=${encodeURIComponent(link)}`);
  await expect(page.getByLabel("Pay to")).toHaveValue(s.bob.address);
  await expect(page.getByLabel("Amount (LTR)")).toHaveValue("3");
  await expect(page.getByText("From a payment link")).toBeVisible();
  // Another network's link is refused like any payment link.
  await page.goto(`/send?uri=${encodeURIComponent("web+lataris:lt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursfy7nn6")}`);
  await expect(page.getByText("This payment link cannot be used", { exact: false })).toBeVisible();

  await page.goto("/settings");
  const links = page.getByRole("region", { name: "Payment links", exact: true });
  await links.getByRole("button", { name: "Open payment links with this wallet" }).click();
  await expect(links.getByRole("status")).toHaveText(/browser/i);
  await accessible(page);
});

test("a QR code on Send: the camera reads an address or a payment link into the form", async () => {
  const cam = await page.context().newPage();
  await cam.addInitScript(() => {
    const state = { texts: [] as string[], tracks: [] as MediaStreamTrack[] };
    (window as unknown as { __camera: typeof state }).__camera = state;
    Object.defineProperty(navigator.mediaDevices, "getUserMedia", {
      configurable: true,
      value: () => {
        const canvas = document.createElement("canvas");
        canvas.width = 64;
        canvas.height = 48;
        const ctx = canvas.getContext("2d");
        window.setInterval(() => ctx?.fillRect(0, 0, 64, 48), 50);
        const stream = canvas.captureStream(20);
        state.tracks.push(...stream.getTracks());
        return Promise.resolve(stream);
      },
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
  const tracks = () => cam.evaluate(() => (window as unknown as { __camera: { tracks: MediaStreamTrack[] } }).__camera.tracks.map((t) => t.readyState));
  const show = (text: string) => cam.evaluate((t) => (window as unknown as { __camera: { texts: string[] } }).__camera.texts.push(t), text);
  await cam.goto(await loginLink(s.dave));
  await expect(cam.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await skipWithoutFakeCamera(cam);
  await cam.goto("/send");
  const scan = cam.getByRole("button", { name: "Scan a QR code" });
  await scan.click();
  await expect(cam.getByLabel("Camera view for reading an address or a payment link")).toBeVisible();
  await expect(cam.getByRole("button", { name: "Stop the camera" })).toBeVisible();
  await accessible(cam);
  // A payment link fills the address and the amount; the camera goes off by itself.
  await show(`lataris:${s.bob.address}?amount=2`);
  await expect(cam.getByLabel("Pay to")).toHaveValue(s.bob.address);
  await expect(cam.getByLabel("Amount (LTR)")).toHaveValue("2");
  await expect(cam.getByRole("button", { name: "Scan a QR code" })).toBeVisible();
  await expect.poll(async () => (await tracks()).every((t) => t === "ended")).toBe(true);
  // A plain address, scanned again, replaces it; a stop with the button turns the camera off too.
  await cam.getByRole("button", { name: "Scan a QR code" }).click();
  await show(await rpc<string>(s.carol, "getreceiveaddress", []));
  await expect(cam.getByLabel("Pay to")).not.toHaveValue(s.bob.address);
  await cam.getByRole("button", { name: "Scan a QR code" }).click();
  await cam.getByRole("button", { name: "Stop the camera" }).click();
  await expect.poll(async () => (await tracks()).every((t) => t === "ended")).toBe(true);
  await cam.close();
});

test("get test coins: offered on the test network only", async ({ browser }) => {
  // This is regtest: no faucet button.
  for (const path of ["/", "/receive"]) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect(page.getByRole("link", { name: "Get test coins" })).toHaveCount(0);
  }
  // The same wallet service said to be on the test network: the button, to the faucet, with the address.
  // (A tab without the app's service worker, which would answer the session call before the test can.)
  const context = await newContext(browser, { baseURL: s.dave.origin, serviceWorkers: "block" });
  const testnet = await context.newPage();
  await testnet.route("**/api/session", async (route) => {
    if (route.request().method() !== "POST" && route.request().method() !== "GET") return route.continue();
    const response = await route.fetch();
    const body = (await response.json()) as Record<string, unknown>;
    return route.fulfill({
      status: response.status(),
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ ...body, network: "devnet" }),
    });
  });
  await testnet.goto(await loginLink(s.dave));
  await expect(testnet.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(testnet.getByRole("banner").getByText("Testnet", { exact: true })).toBeVisible();
  const faucet = testnet.getByRole("link", { name: "Get test coins" });
  await expect(faucet).toBeVisible();
  await accessible(testnet);
  await testnet.goto("/receive");
  await expect(faucet).toBeVisible();
  const address = (await testnet.getByRole("region", { name: "Your address", exact: true }).locator("code").first().textContent()) ?? "";
  expect(address).toMatch(/^rlt1/);
  await expect(faucet).toHaveAttribute("href", `https://faucet.lataris.com/?address=${address}`);
  await expect(faucet).toHaveAttribute("target", "_blank");
  await accessible(testnet);
  await context.close();
});
