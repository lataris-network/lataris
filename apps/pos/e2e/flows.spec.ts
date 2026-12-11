// Every flow of the point of sale, in order, against real services: a sale paid exactly (seen, then
// in a block, then the receipt), an underpaid sale and asking for the rest, an invoice that expires,
// one paid after it expired, a reload and a server restart in the middle of a sale, signing in with
// an access token, and the server refusing what a till must not do (other methods, other origins).

import { parsePaymentUri } from "@ltr/sdk";
import { type BrowserContext, expect, type Page, test } from "@playwright/test";
import { type ChildProcess, spawn } from "node:child_process";
import path from "node:path";
import { accessible, freePort, loadState, LOCKED_TOKEN, mine, pay, REPO, shownLedger, type State, waitFor, wallet } from "./harness";

test.describe.configure({ mode: "serial" });

let s: State;
let context: BrowserContext;
let page: Page;
const problems: string[] = [];

test.beforeAll(async ({ browser }) => {
  s = loadState();
  context = await browser.newContext();
  page = await context.newPage();
  page.on("console", (m) => {
    if (m.type() === "error") problems.push(m.text());
  });
  page.on("pageerror", (e) => problems.push(e.message));
});

test.afterAll(async () => {
  await context.close();
});

async function typeAmount(p: Page, amount: string) {
  for (const c of amount) {
    await p.getByRole("button", { name: c === "." ? "Decimal point" : c, exact: true }).click();
  }
}

async function paymentLink(p: Page) {
  const uri = (await p.locator(".pos-link code").textContent()) ?? "";
  return { uri, request: parsePaymentUri(uri, "regtest") };
}

test("a sale paid exactly: seen, in a block, receipt", async () => {
  await page.goto(s.pos);
  await expect(page.getByTestId("amount")).toHaveText("0");
  // Before an amount is typed the one action says what it needs, not a grey "Charge".
  await expect(page.getByRole("button", { name: "Enter an amount", exact: true })).toBeDisabled();
  await accessible(page);
  await typeAmount(page, "0.00001");
  await expect(page.getByText("At least 0.00005 LTR")).toBeVisible();
  await page.getByRole("button", { name: "Delete last digit" }).click();
  await page.getByRole("button", { name: "Clear" }).click();
  // The keyboard works too.
  await page.keyboard.type("1.5");
  await expect(page.getByTestId("amount")).toHaveText("1.5");
  await page.getByLabel("Note for the customer (optional)").fill("Table 4");
  await page.getByRole("button", { name: "Charge 1.5 LTR" }).click();

  // The total is the page's heading and large figure: its label, then all 8 decimals (the kit's <Figure>).
  await expect(page.getByRole("heading", { level: 1 })).toHaveText(`To pay ${shownLedger(150_000_000n)} LTR`);
  await expect(page.getByTestId("status")).toHaveText("Waiting for payment");
  await expect(page.getByRole("img", { name: "Payment code for 1.5 LTR" })).toBeVisible();
  await expect(page.getByTestId("countdown")).toHaveText(/^1[45]:\d\d$/);
  const { uri, request } = await paymentLink(page);
  expect(request.amount).toBe(150_000_000n);
  expect(request.label).toBe("Table 4");
  expect(uri).toMatch(/^lataris:rlt1[a-z0-9]+\?amount=1\.5&label=Table%204$/);
  await accessible(page);

  const txid = await pay(s, request.address, "1.5");
  await expect(page.getByTestId("status")).toHaveText("Payment seen, not in a block yet");
  await expect(page.getByTestId("advice")).toContainText("not paid yet");
  await expect(page.getByRole("img", { name: /Payment code/ })).toHaveCount(0);
  // Not in a block yet: nothing on the screen says received or paid. The status says "not in a block
  // yet"; the note says only why the code is gone (said once).
  await expect(page.getByTestId("qr-note")).toHaveText("The code is hidden so nobody pays twice.");
  expect((await page.getByTestId("qr-note").textContent()) ?? "").not.toMatch(/received|paid/i);
  await expect(page.getByRole("button", { name: "Receipt" })).toHaveCount(0);

  await mine(s, 1, s.customer.address);
  await expect(page.getByTestId("status")).toHaveText("Paid · 1 confirmation");
  await expect(page.getByTestId("announcer")).toHaveText("Paid · 1 confirmation");
  await expect(page.getByText(/Each confirmation makes a payment harder to reverse/)).toBeVisible();
  // A payment is never called "final".
  expect(((await page.locator("main").textContent()) ?? "").replace(/never final/gi, "")).not.toMatch(/\bfinal/i);
  await accessible(page);

  await page.getByRole("button", { name: "Receipt" }).click();
  const receipt = page.getByRole("region", { name: "Receipt", exact: true });
  await expect(receipt).toContainText(`${shownLedger(150_000_000n)} LTR`);
  await expect(receipt).toContainText("Table 4");
  await expect(receipt).toContainText(txid);
  await expect(receipt).toContainText("Paid · 1 confirmation");
  // The network as people know it (regtest here; the public test network's is Testnet).
  await expect(receipt).toContainText("Regtest");
  await accessible(page);
  await page.getByRole("button", { name: "New sale" }).click();
  await expect(page.getByTestId("amount")).toHaveText("0");
});

test("an underpaid sale, and asking for the rest", async () => {
  await typeAmount(page, "2");
  await page.getByRole("button", { name: "Charge 2 LTR" }).click();
  await expect(page.getByTestId("status")).toHaveText("Waiting for payment");
  const { request } = await paymentLink(page);
  await pay(s, request.address, "1.5");
  await expect(page.getByTestId("status")).toHaveText("Payment seen, not in a block yet");
  await mine(s, 1, s.customer.address);
  await expect(page.getByTestId("status")).toHaveText("Underpaid · 1 confirmation");
  await expect(page.getByTestId("advice")).toContainText("0.5 LTR short");
  await expect(page.getByRole("button", { name: "Receipt" })).toHaveCount(0);
  await accessible(page);
  await page.getByRole("button", { name: "Ask for the rest (0.5 LTR)" }).click();
  await expect(page.getByTestId("amount")).toHaveText("0.5");
  await page.getByRole("button", { name: "Charge 0.5 LTR" }).click();
  await expect(page.getByTestId("status")).toHaveText("Waiting for payment");
  const rest = await paymentLink(page);
  expect(rest.request.amount).toBe(50_000_000n);
  expect(rest.request.address).not.toBe(request.address);
  await page.getByRole("button", { name: "Cancel" }).click();
});

test("an invoice that expires unpaid", async () => {
  const quick = await context.newPage();
  await quick.goto(s.quick);
  await typeAmount(quick, "1");
  await quick.getByRole("button", { name: "Charge 1 LTR" }).click();
  await expect(quick.getByTestId("status")).toHaveText("Waiting for payment");
  await expect(quick.getByTestId("status")).toHaveText("Expired unpaid", { timeout: 30_000 });
  await expect(quick.getByRole("img", { name: /Payment code/ })).toHaveCount(0);
  // An expired invoice is no longer "to pay", and offers no payment link to pay it with.
  await expect(quick.getByRole("heading", { level: 1 })).toHaveText(`Asked ${shownLedger(100_000_000n)} LTR`);
  await expect(quick.locator(".pos-link")).toHaveCount(0);
  await accessible(quick);
  await quick.getByRole("button", { name: "Charge 1 LTR again" }).click();
  await expect(quick.getByTestId("amount")).toHaveText("1");
  await quick.close();
});

test("a payment that arrives after the invoice expired still shows", async () => {
  const quick = await context.newPage();
  await quick.goto(s.quick);
  await typeAmount(quick, "1");
  await quick.getByRole("button", { name: "Charge 1 LTR" }).click();
  const { request } = await paymentLink(quick);
  await expect(quick.getByTestId("status")).toHaveText("Expired unpaid", { timeout: 30_000 });
  await expect(quick.getByRole("button", { name: "Charge 1 LTR again" })).toBeVisible();
  // The customer's wallet sends anyway: links carry no expiry. walletd counts a payment late when it
  // is first seen after the expiry second (`seen > expires`, whole seconds), so pay past that second.
  await quick.waitForTimeout(1_500);
  await pay(s, request.address, "1");
  await expect(quick.getByTestId("status")).toHaveText("Payment seen after it expired, not in a block yet");
  await expect(quick.getByRole("button", { name: /again/ })).toHaveCount(0);
  await mine(s, 1, s.customer.address);
  await expect(quick.getByTestId("status")).toHaveText("Paid, after it expired · 1 confirmation");
  await expect(quick.getByRole("button", { name: "Receipt" })).toBeVisible();
  await accessible(quick);
  await quick.close();
});

test("a reload reopens the sale; after a server restart the till says it can no longer follow it", async () => {
  // A POS server of this test's own, so it can be stopped (by its PID) and started again.
  const port = await freePort();
  const url = `http://127.0.0.1:${port}`;
  const main = path.join(REPO, "apps", "pos", "server", "dist", "main.js");
  const args = [main, "--network", "regtest", "--port", String(port), "--wallet-url", s.shop.url, "--wallet-cookie", s.shop.cookie];
  const startServer = async () => {
    const child = spawn(process.execPath, args, { stdio: "ignore" });
    await waitFor(`the POS server at ${url}`, 15_000, async () => ((await fetch(`${url}/`)).ok ? true : undefined));
    return child;
  };
  const stopServer = (child: ChildProcess) =>
    new Promise<void>((resolve) => {
      if (child.exitCode !== null || child.pid === undefined) return resolve();
      child.once("exit", () => resolve());
      process.kill(child.pid, "SIGTERM");
    });
  let server = await startServer();
  const till = await context.newPage();
  try {
    await till.goto(url);
    await typeAmount(till, "2");
    await till.getByRole("button", { name: "Charge 2 LTR" }).click();
    await expect(till.getByTestId("status")).toHaveText("Waiting for payment");
    const { uri, request } = await paymentLink(till);
    const id = (await wallet(s.shop).listInvoices())[0]?.id ?? 0;
    expect(id).toBeGreaterThan(0);

    // A reload brings the same sale back, not the keypad.
    await till.reload();
    await expect(till.getByTestId("status")).toHaveText("Waiting for payment");
    expect((await paymentLink(till)).uri).toBe(uri);

    // The server restarts and forgets the invoices it made; the customer pays meanwhile.
    await stopServer(server);
    server = await startServer();
    await pay(s, request.address, "2");
    await expect(till.getByTestId("status")).toHaveText("No longer followed");
    await expect(till.getByRole("img", { name: /Payment code/ })).toHaveCount(0);
    await expect(till.getByTestId("advice")).toContainText(`Check payment request #${id} in the wallet before charging again`);
    await expect(till.getByTestId("advice")).toContainText("may have paid");
    await expect(till.getByText(/Trying again/)).toHaveCount(0);
    await expect(till.locator(".pos-link")).toHaveCount(0);
    await expect(till.getByRole("button", { name: /Charge|Cancel/ })).toHaveCount(0);
    await accessible(till);
    // The wallet has the payment the till could no longer see.
    expect((await wallet(s.shop).getInvoice(id)).status).toBe("pending");

    // A reload now says the same, rather than dropping the sale.
    await till.reload();
    await expect(till.getByRole("heading", { name: `Payment request #${id}` })).toBeVisible();
    await expect(till.getByTestId("status")).toHaveText("No longer followed");
    await expect(till.getByTestId("advice")).toContainText(`Check payment request #${id} in the wallet`);
    await accessible(till);
    await till.getByRole("button", { name: "New sale" }).click();
    await expect(till.getByTestId("amount")).toHaveText("0");
    await till.reload();
    await expect(till.getByTestId("amount")).toHaveText("0");
  } finally {
    await till.close();
    await stopServer(server);
  }
  // Leave the customer's payment in a block, so later tests start from a settled chain.
  await mine(s, 1, s.customer.address);
});

test("signing in with the access token: from the link, and pasted", async ({ browser }) => {
  const link = `${s.locked}/#token=${LOCKED_TOKEN}`;
  const first = await browser.newContext();
  const p1 = await first.newPage();
  await p1.goto(link);
  await expect(p1.getByTestId("amount")).toHaveText("0");
  expect(p1.url()).not.toContain("token");
  await first.close();

  const second = await browser.newContext();
  const p2 = await second.newPage();
  await p2.goto(s.locked);
  await expect(p2.getByRole("heading", { name: "Sign in to this point of sale" })).toBeVisible();
  await accessible(p2);
  const field = p2.getByLabel("Access token or link");
  await field.fill(`${s.locked}/#token=${LOCKED_TOKEN.toLowerCase()}`);
  await p2.getByRole("button", { name: "Sign in" }).click();
  await expect(p2.getByText("That access token was refused.")).toBeVisible();
  await field.fill(link);
  await p2.getByRole("button", { name: "Sign in" }).click();
  await expect(p2.getByTestId("amount")).toHaveText("0");
  await second.close();
});

test("the server passes on nothing but createinvoice and getinvoice", async () => {
  await page.goto(s.pos);
  const statuses = await page.evaluate(async () => {
    const { csrf } = (await (await fetch("/api/session")).json()) as { csrf: string };
    const out: Record<string, number> = {};
    for (const method of ["send", "getbalances", "listinvoices", "revealmnemonic", "stop"]) {
      const r = await fetch("/api/rpc", {
        method: "POST",
        headers: { "content-type": "application/json", "x-csrf-token": csrf },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params: {} }),
      });
      out[method] = r.status;
    }
    return out;
  });
  expect(statuses).toEqual({ send: 403, getbalances: 403, listinvoices: 403, revealmnemonic: 403, stop: 403 });
  // The browser logs each of these five refusals; they are the point of this test.
  const refused = problems.filter((p) => p.includes("status of 403"));
  expect(refused).toHaveLength(5);
  problems.splice(0, problems.length, ...problems.filter((p) => !p.includes("status of 403")));
});

test("a page on another origin cannot make invoices", async () => {
  const before = (await wallet(s.shop).listInvoices()).length;
  const other = await context.newPage();
  // An attacker's page on another origin, with no content security policy of its own.
  await other.route("http://attacker.test/**", (r) =>
    r.fulfill({ contentType: "text/html", body: "<!doctype html><title>other site</title><p>hello</p>" }),
  );
  await other.goto("http://attacker.test/");
  const results = await other.evaluate(async (target) => {
    const body = JSON.stringify({ jsonrpc: "2.0", id: 1, method: "createinvoice", params: { amount: "1" } });
    const out: string[] = [];
    try {
      const r = await fetch(`${target}/api/rpc`, {
        method: "POST",
        credentials: "include",
        headers: { "content-type": "application/json", "x-csrf-token": "guess" },
        body,
      });
      out.push(`cors ${r.status}`);
    } catch {
      out.push("cors blocked");
    }
    // A "simple" request needs no preflight. The browser may block it (local-network protection)
    // or send it; either way its answer is unreadable here, and the server refuses it (no
    // session cookie, no CSRF token, foreign Origin, not JSON: server.test.ts). What counts is
    // checked below: no invoice was made.
    await fetch(`${target}/api/rpc`, { method: "POST", mode: "no-cors", credentials: "include", body }).catch(() => undefined);
    return out;
  }, s.pos);
  expect(results).toEqual(["cors blocked"]);
  // A form posted from the other page.
  await other.setContent(
    `<form method="post" action="${s.pos}/api/rpc" enctype="text/plain"><input name='{"jsonrpc":"2.0","id":1,"method":"createinvoice","params":{"amount":"1"},"x":"' value='"}'><button>go</button></form>`,
  );
  await Promise.all([other.waitForEvent("load").catch(() => undefined), other.getByRole("button", { name: "go" }).click()]);
  await other.close();
  expect((await wallet(s.shop).listInvoices()).length).toBe(before);
});

test("no errors in the console (CSP included)", () => {
  expect(problems).toEqual([]);
});
