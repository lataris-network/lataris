// The whole way on regtest with real services: a link signed by the SDK and one made by ltr-wallet-cli each open
// an invoice on ltr-walletd's pay listener, which serves this built page from inside the binary; the customer
// pays it, the page follows the payment to "Paid.", and the shop's webhook tells the shop. Then what goes
// differently: a part paid, too much, too late, never, a payment taken back or replaced, and a reorganisation.
// The shop asks for two confirmations (--regtest-confirmations), so that "Payment received" has its place.
import { JsonRpcClient, NodeClient, signPayLink, WalletClient } from "@ltr/sdk";
import { cookieAuth } from "@ltr/sdk/node";
import { expect, type Page, test } from "@playwright/test";
import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import { existsSync, mkdtempSync, openSync, readFileSync, rmSync } from "node:fs";
import { createServer, type Server } from "node:http";
import { createServer as createTcp } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { en } from "../src/i18n/en";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const bin = (name: string) => path.join(REPO, "target", "debug", name);
const PASSWORD = "customer wallet password";
const KEY = /^[0-9a-f]{64}$/;

const children: ChildProcess[] = [];
interface Hook {
  confirmed?: boolean;
  confirmations?: number;
  confirmations_needed?: number;
  undone?: boolean;
  invoice?: { label?: string; status?: string; late?: boolean };
}
const hooks: Hook[] = [];
let hookServer: Server;
let dir = "";
let base = "";
let node: NodeClient;
let customer: WalletClient;
let customerAddress = "";

function start(name: string, cmd: string, args: string[]) {
  const log = openSync(path.join(dir, `${name}.log`), "a");
  children.push(spawn(cmd, args, { stdio: ["ignore", log, log] }));
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const s = createTcp();
    s.once("error", reject);
    s.listen(0, "127.0.0.1", () => {
      const a = s.address();
      s.close(() => resolve(typeof a === "object" && a ? a.port : 0));
    });
  });
}

async function until<T>(what: string, probe: () => Promise<T | undefined>): Promise<T> {
  const end = Date.now() + 30_000;
  let last: unknown;
  while (Date.now() < end) {
    try {
      const v = await probe();
      if (v !== undefined) return v;
    } catch (e) {
      last = e;
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error(`timed out waiting for ${what}: ${String(last)}`);
}

test.beforeAll(async () => {
  test.setTimeout(120_000);
  for (const b of ["latarisd", "ltr-walletd", "ltr-wallet-cli"]) {
    if (!existsSync(bin(b))) throw new Error(`missing ${bin(b)}: build this page, then cargo build -p latarisd -p ltr-walletd`);
  }
  dir = mkdtempSync(path.join(tmpdir(), "ltr-pay-e2e-"));
  hookServer = createServer((req, res) => {
    let body = "";
    req.on("data", (c: Buffer) => (body += c.toString()));
    req.on("end", () => {
      hooks.push(JSON.parse(body) as Hook);
      res.writeHead(200).end();
    });
  });
  await new Promise<void>((ok) => hookServer.listen(0, "127.0.0.1", ok));
  const at = hookServer.address();
  const hookPort = typeof at === "object" && at ? at.port : 0;
  const rpcPort = await freePort();
  const p2pPort = await freePort();
  const shopPort = await freePort();
  const customerPort = await freePort();
  const payPort = await freePort();
  base = `http://127.0.0.1:${payPort}`;
  const nodeUrl = `http://127.0.0.1:${rpcPort}/`;
  const client = (url: string, cookie: string) => new JsonRpcClient({ url, auth: cookieAuth(cookie) });
  const common = ["--network", "regtest", "--datadir", dir];
  start("node", bin("latarisd"), [...common, "--rpcport", String(rpcPort), "--p2pport", String(p2pPort), "--nolisten"]);
  node = new NodeClient(client(nodeUrl, path.join(dir, "regtest", ".cookie")));
  await until("latarisd", async () => ((await node.call("getblockcount", [])) !== null ? true : undefined));
  const wallet = async (name: string, port: number, extra: string[]) => {
    start(name, bin("ltr-walletd"), [...common, "--walletdir", path.join(dir, name), "--rpcport", String(port), "--node-url", nodeUrl, "--poll-ms", "200", ...extra]);
    const c = new WalletClient(client(`http://127.0.0.1:${port}/`, path.join(dir, name, ".cookie")), "regtest");
    await until(name, async () => (await c.getWalletInfo()) ?? undefined);
    await c.call("createwallet", { password: PASSWORD });
    return c;
  };
  customer = await wallet("customer", customerPort, []);
  customerAddress = await customer.getNewAddress();
  await node.call("generatetoaddress", [130, customerAddress]);
  await until("the customer's coins", async () => ((await customer.getBalances()).confirmed > 0n ? true : undefined));
  // Started last: a node with no block yet is still catching up by its own account, and no order is taken then.
  const shop = await wallet("shop", shopPort, [
    ...["--pay-bind", `127.0.0.1:${payPort}`, "--pay-public-url", base, "--pay-shop-name", "Corner Café"],
    ...["--pay-return-url", "https://shop.example/orders/{reference}"],
    ...["--webhook-url", `http://127.0.0.1:${hookPort}/hook`, "--webhook-allow-private", "--webhook-retry-ms", "200"],
    ...["--regtest-confirmations", "2", "--pay-invoices-per-minute", "60"],
  ]);
  await until("the shop's first sync", async () => {
    const health = (await shop.call("getwallethealth", [])) as { node: { in_touch: boolean } };
    return health.node.in_touch || undefined;
  });
});

test.afterAll(async () => {
  for (const c of children) c.kill();
  hookServer?.close();
  await new Promise((r) => setTimeout(r, 500));
  if (dir) rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
});

const says = (page: Page, text: string) => page.getByRole("status").filter({ hasText: text });
const openInWallet = (page: Page) => page.getByRole("link", { name: "Open in wallet" });
const mine = (blocks: number) => node.call("generatetoaddress", [blocks, customerAddress]) as Promise<string[]>;
/** The shop's own rule: ship when the webhook says `"confirmed": true`. */
const told = (reference: string) => hooks.filter((h) => h.invoice?.label === reference);

async function unlock() {
  await customer.call("unlock", { password: PASSWORD, timeout: 300 });
}

/** A signed link for `reference`, opened: the page waits for the payment. Returns the address it shows. */
async function openOrder(page: Page, reference: string, amount: string, seconds = 3_600): Promise<string> {
  const key = readFileSync(path.join(dir, "shop", "pay.key"), "utf8").trim();
  await page.goto(await signPayLink({ baseUrl: base, key, amount, reference, expires: new Date(Date.now() + seconds * 1000) }));
  await expect(says(page, "Waiting for your payment.")).toBeVisible();
  return await addressOnPage(page, amount);
}

/** The address in the page's payment link, which must ask for `amount`. */
async function addressOnPage(page: Page, amount: string): Promise<string> {
  const uri = (await openInWallet(page).getAttribute("href")) ?? "";
  expect(uri).toMatch(new RegExp(`[?&]amount=${amount.replace(".", "\\.")}(&|$)`));
  const address = /^lataris:([a-z0-9]+)\?/.exec(uri)?.[1] ?? "";
  expect(address).not.toBe("");
  return address;
}

async function payOnPage(page: Page, link: string, reference: string, amount: string, text: string) {
  const bad: string[] = [];
  page.on("request", (r) => {
    if (r.url().startsWith("http") && !r.url().startsWith(`${base}/`)) bad.push(r.url());
  });
  page.on("console", (m) => {
    if (m.type() === "error") bad.push(m.text());
  });
  page.on("pageerror", (e) => bad.push(e.message));
  await page.goto(link);
  await expect(page).toHaveURL(new RegExp(`^${base}/i/[0-9a-f]{64}$`));
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Payment to Corner Café");
  await expect(page.getByText(text, { exact: true })).toBeVisible();
  await expect(says(page, "Waiting for your payment.")).toBeVisible();
  const address = await addressOnPage(page, amount);
  await unlock();
  await customer.send({ address, amount });
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible();
  await expect(openInWallet(page)).toHaveCount(0);
  await mine(1);
  await expect(says(page, "Payment received. Waiting for more confirmations.")).toBeVisible();
  await expect(page.getByText("Confirmations: 1 of 2.")).toBeVisible();
  // One confirmation is "paid" to the webhook, as it always was, and not yet what a shop ships on.
  const first = await until(`the first webhook for ${reference}`, async () => told(reference).find((h) => h.invoice?.status === "paid"));
  expect([first.confirmed, first.confirmations, first.confirmations_needed]).toEqual([false, 1, 2]);
  await mine(1);
  await expect(says(page, "Paid.")).toBeVisible();
  await expect(page.getByRole("link", { name: "Return to the shop" })).toHaveAttribute("href", `https://shop.example/orders/${reference}`);
  await until(`the confirmed webhook for ${reference}`, async () => told(reference).find((h) => h.confirmed === true && h.confirmations === 2));
  // Opened again, the same link leads to the same, paid, invoice.
  const url = page.url();
  await page.goto(link);
  await expect(page).toHaveURL(url);
  await expect(says(page, "Paid.")).toBeVisible();
  expect(bad).toEqual([]);
}

test("a link signed by the SDK is opened, paid, confirmed and told to the shop", async ({ page }) => {
  const key = readFileSync(path.join(dir, "shop", "pay.key"), "utf8").trim();
  expect(key).toMatch(KEY);
  const link = await signPayLink({ baseUrl: base, key, amount: "1.5", reference: "1042", expires: new Date(Date.now() + 3_600_000), text: "Two coffees & cake" });
  await payOnPage(page, link, "1042", "1.5", "Two coffees & cake");
});

test("a link made by ltr-wallet-cli is opened, paid, confirmed and told to the shop", async ({ page }) => {
  const link = execFileSync(
    bin("ltr-wallet-cli"),
    ["--network", "regtest", "--walletdir", path.join(dir, "shop"), "invoice", "pay-link", "--base-url", base, "--amount", "0.25", "--reference", "1043", "--text", "Tea"],
    { encoding: "utf8" },
  ).trim();
  await payOnPage(page, link, "1043", "0.25", "Tea");
});

test("a part paid, then the rest: the page asks for the missing part only", async ({ page }) => {
  const address = await openOrder(page, "2001", "1.5");
  await unlock();
  await customer.send({ address, amount: "1" });
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toContainText("Still missing: 0.5");
  await mine(1);
  await expect(says(page, "Not paid in full.")).toContainText("Received so far: 1");
  expect(await addressOnPage(page, "0.5")).toBe(address);
  await customer.send({ address, amount: "0.5" });
  await expect(openInWallet(page)).toHaveCount(0);
  await mine(1);
  await expect(says(page, "Payment received. Waiting for more confirmations.")).toBeVisible();
  expect(told("2001").some((h) => h.confirmed)).toBe(false);
  await mine(1);
  await expect(says(page, "Paid.")).toBeVisible();
  await until("the confirmed webhook", async () => told("2001").find((h) => h.confirmed));
});

test("too much paid: paid, with what arrived and whom to ask", async ({ page }) => {
  const address = await openOrder(page, "2002", "0.5");
  await unlock();
  await customer.send({ address, amount: "0.75" });
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible();
  await mine(1);
  await expect(says(page, "Payment received. Waiting for more confirmations.")).toContainText("Ask the shop about the difference.");
  await expect(openInWallet(page)).toHaveCount(0);
  await mine(1);
  await expect(says(page, "Paid.")).toContainText("Ask the shop about the difference.");
  await until("the confirmed webhook", async () => told("2002").find((h) => h.confirmed && h.invoice?.status === "overpaid"));
});

test("not paid in time: expired without a code; a payment that comes later is shown as late", async ({ page }) => {
  const address = await openOrder(page, "2003", "0.5", 6);
  await expect(says(page, "This payment request has expired.")).toBeVisible({ timeout: 20_000 });
  await expect(openInWallet(page)).toHaveCount(0);
  await expect(page.locator(".pay-address-text")).toHaveCount(0);
  // Sent all the same, from a wallet that had copied the address.
  await unlock();
  await customer.send({ address, amount: "0.5" });
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toContainText("after the time to pay had ended");
  await mine(2);
  await expect(says(page, "Payment received after the time to pay had ended.")).toContainText("The shop decides whether to accept it.");
  await expect(says(page, "Paid.")).toHaveCount(0);
  const last = await until("the confirmed webhook", async () => told("2003").find((h) => h.confirmed));
  expect(last.invoice?.late).toBe(true);
});

test("a payment with its fee raised is one payment; one taken back is said to be gone", async ({ page }) => {
  const address = await openOrder(page, "2004", "0.5");
  await unlock();
  const sent = (await customer.call("send", { address, amount: "0.5", fee_rate: 2 })) as { txid: string };
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible();
  const raised = (await customer.call("bumpfee", { txid: sent.txid, fee_rate: 6 })) as { txid: string };
  // Long enough for a sync of the shop's wallet (every 200 ms) to see the replacement.
  await page.waitForTimeout(1_500);
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible();
  await expect(says(page, en["state.dropped"])).toHaveCount(0);
  await expect(openInWallet(page)).toHaveCount(0);
  await customer.call("cancelpayment", { txid: raised.txid, fee_rate: 20 });
  await expect(says(page, en["state.dropped"])).toContainText("Look in your wallet before you pay again.");
  await expect(openInWallet(page)).toHaveCount(0);
  await page.getByRole("button", { name: "Show how to pay" }).click();
  expect(await addressOnPage(page, "0.5")).toBe(address);
  await customer.send({ address, amount: "0.5" });
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible();
  await mine(2);
  await expect(says(page, "Paid.")).toBeVisible();
  await until("the confirmed webhook", async () => told("2004").find((h) => h.confirmed));
});

test("a reorganisation after \"Paid.\" shows without a reload, and the shop is told", async ({ page }) => {
  // The page asks once a minute once it is paid.
  test.setTimeout(180_000);
  const address = await openOrder(page, "2005", "0.5");
  await unlock();
  await customer.send({ address, amount: "0.5" });
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible();
  const [block] = await mine(2);
  await expect(says(page, "Paid.")).toBeVisible();
  await until("the confirmed webhook", async () => told("2005").find((h) => h.confirmed));
  const before = told("2005").length;
  await node.call("invalidateblock", [block]);
  await expect(says(page, "Payment seen. Waiting for confirmation.")).toBeVisible({ timeout: 90_000 });
  await expect(says(page, "Paid.")).toHaveCount(0);
  const undone = await until("the webhook that takes it back", async () => told("2005").slice(before).find((h) => h.undone));
  expect([undone.confirmed, undone.confirmations]).toEqual([false, 0]);
  // The chain goes on with the payment in it.
  await mine(1);
  await expect(says(page, "Payment received. Waiting for more confirmations.")).toBeVisible();
  await mine(1);
  await expect(says(page, "Paid.")).toBeVisible();
  await until("confirmed once more", async () => told("2005").slice(before).find((h) => h.confirmed));
});
