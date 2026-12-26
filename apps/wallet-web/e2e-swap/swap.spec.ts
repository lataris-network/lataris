// The swap screens (New swap, Your swaps, one swap) against a mocked wallet service: every JSON-RPC call is
// answered here from fixtures, by method, so the screens are checked in every state without a node, a
// wallet service or Bitcoin. Run with playwright.swap.config.ts. SWAPUI_SHOTS=<folder> keeps a full-page
// screenshot of every screen in each project (1440 × 900 and 390 × 844, light and dark).
//
// The browser wallet (VITE_WALLET_BACKEND=browser) has no swaps: its build is not this one, so the helper
// that tells it apart and its Swap card are checked in src/pages/SwapApi.test.ts.

import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync } from "node:fs";
import path from "node:path";
import { en } from "../src/i18n/en";

const CSRF_KEY = "ltr.wallet.csrf";
const NOW = Math.floor(Date.now() / 1000);
const SHOTS = process.env.SWAPUI_SHOTS;
if (SHOTS) mkdirSync(SHOTS, { recursive: true });

type Json = Record<string, unknown>;
type Handler = (params: Json) => unknown;

class RpcError extends Error {
  code: number;
  data: Json | undefined;
  constructor(code: number, message: string, data?: Json) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

/** An amount as the wallet API gives it: the decimal string and its `_units`. */
function amounts(name: string, value: string): Json {
  return { [name]: value, [`${name}_units`]: Math.round(Number(value) * 1e8) };
}

// ---------------------------------------------------------------------------------------------------
// Fixtures: the comps' figures
// ---------------------------------------------------------------------------------------------------

const HALDEN = { name: "Halden", url: "https://halden.example", source: "added" };
const TESTNET = { name: "Testnet maker", url: "https://maker.lataris.example", source: "list" };
const KESTREL = { name: "Kestrel", url: "https://kestrel.example", source: "list" };
const OSPREY = { name: "Osprey", url: "https://osprey.example", source: "list" };

const BTC_ADDR = "tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2mkd5j9";
const DEPOSIT = "tb1qqd0tj9r0egjcpkekj8ky0ghatzesu6wy05cgyd";
const LTR_PAYOUT = "rlt1pzyhyk6y952lae7gkxdgxmz48cnsluxec24egltxfucpjq026w72qsc49vq";
const LOCK_TX = "81fbbbe1f306a9785e402f4a3f26655b4d16a8b2730924a145d3e44f09c5f389";
const MAKER_TX = "f7ccc6015a195af21f2b406b5e8420e591dad830e7ff33dbeb9220ad4819a16e";
const CLAIM_TX = "3b9e0c7a51d2f4e8a6c0b19d7e35f2a48c6d1e09b7a3f5c2d8e4b6a1c9f07d23";
const REFUND_TX = "c04d7e2a9b18f6e35a0d4c7b29e1f8a6d3b5c0e9f7a2d4b6c8e1a3f5d7b9c0e2";
const BTC_LOCK_TX = "5e2f9a0c3d7b1e8f6a4c2d9b0e7f3a5c1d8b6e4f2a0c9d7b5e3f1a8c6d4b2e0f";

const BALANCES = {
  ...amounts("confirmed", "1026.882"),
  ...amounts("unconfirmed", "0"),
  ...amounts("immature", "0"),
  ...amounts("total", "1026.882"),
};

function walletInfo(locked = false): Json {
  return {
    loaded: true,
    network: "regtest",
    kind: "hd",
    locked,
    unlocked_for: locked ? null : 900,
    synced_height: 1_283_058,
    birth_height: 1,
    txcount: 12,
    gap_exceeded: false,
    gap_window: 20,
    gap_window_set: null,
    gap_window_max: 1000,
    node_height: 1_283_058,
    sync_error: null,
    balances: BALANCES,
  };
}

const BTC_PAIR = { id: "btc", asset: "BTC", chain: "bitcoin", available: true };

function swapInfo(over: Json = {}): Json {
  return {
    available: true,
    reason: null,
    network: "regtest",
    bitcoin_network: "signet",
    pairs: [BTC_PAIR],
    makers: [HALDEN, TESTNET, KESTREL],
    locked: false,
    encrypted_db: true,
    btc_hrp: "tb",
    ...over,
  };
}

function quote(maker: Json, o: { pay: string; locks: string; get: string; rate: string; eff: string; expiresIn: number }, btc = false): Json {
  return {
    maker,
    quote: { bytes: `0a${String(maker.name).length}`, signature: "0c0d" },
    pay_asset: btc ? "BTC" : "LTR",
    get_asset: btc ? "LTR" : "BTC",
    ...amounts("pay", o.pay),
    ...amounts("pay_fee", btc ? "0.0000141" : "0.0000542"),
    ...amounts("maker_locks", o.locks),
    ...amounts("get_fee", btc ? "0.0000542" : "0.0000124"),
    ...amounts("get", o.get),
    ...amounts("rate", o.rate),
    ...amounts("effective_rate", o.eff),
    expires: NOW + o.expiresIn,
    expires_in: o.expiresIn,
    ...amounts("min", btc ? "0.0005" : "10"),
    ...amounts("max", btc ? "0.05" : "5000"),
  };
}

/** The comp's three quotes, sent out of order: the page puts the best first. */
function quotesFor(params: Json, errors: Json[] = []): Json {
  const direction = String(params.direction);
  const amount = String(params.amount);
  const btc = direction === "sell_btc_for_ltr";
  const list = btc
    ? [
        quote(KESTREL, { pay: amount, locks: "826.1", get: "826.0999458", rate: "413050", eff: "412700", expiresIn: 72 }, true),
        quote(HALDEN, { pay: amount, locks: "828.3", get: "828.2999458", rate: "414150", eff: "413800", expiresIn: 41 }, true),
      ]
    : [
        quote(KESTREL, { pay: amount, locks: "0.00191892", get: "0.00190652", rate: "416900", eff: "419613", expiresIn: 72 }),
        quote(HALDEN, { pay: amount, locks: "0.00192933", get: "0.00191693", rate: "414650", eff: "417334", expiresIn: 41 }),
        quote(TESTNET, { pay: amount, locks: "0.00192678", get: "0.00191438", rate: "415200", eff: "417890", expiresIn: 178 }),
      ];
  return { direction, ...amounts("amount", amount), quotes: list, errors };
}

const leg = (chain: string, txid: string | null, confirmations: number, needed: number) => ({ chain, txid, confirmations, needed });

function sellLtr(id: string, over: Json): Json {
  return {
    id,
    direction: "sell_ltr_for_btc",
    state: "locked",
    step: 2,
    next: "wait_confirmations",
    maker: HALDEN,
    restored: false,
    created: NOW - 1800,
    pay_asset: "LTR",
    get_asset: "BTC",
    ...amounts("pay", "800"),
    ...amounts("get", "0.00192933"),
    own_lock: null,
    own_lock_needed: 10,
    maker_lock: null,
    maker_lock_needed: 2,
    claim: null,
    refund: null,
    refund_at: NOW + 83_670,
    refund_in: 83_670,
    refund_open: false,
    claim_window_in: null,
    lock_by: NOW + 1380,
    lock_by_in: 1380,
    fund_by: NOW + 540,
    fund_by_in: 540,
    deposit: null,
    payout_address: BTC_ADDR,
    attention: [],
    can_cancel: false,
    can_refund_now: false,
    keys_in_memory: true,
    ...over,
  };
}

function sellBtc(id: string, over: Json): Json {
  return sellLtr(id, {
    direction: "sell_btc_for_ltr",
    pay_asset: "BTC",
    get_asset: "LTR",
    ...amounts("pay", "0.002"),
    ...amounts("get", "828.3"),
    payout_address: LTR_PAYOUT,
    own_lock_needed: 2,
    maker_lock_needed: 10,
    ...over,
  });
}

/** One swap in every state the service reports, and the ways a state can look. */
const SWAPS: Record<string, Json> = {
  accepted: sellLtr("accepted", { state: "accepted", step: 1, next: "fund", can_cancel: true }),
  "own-lock": sellLtr("own-lock", { state: "accepted", step: 1, next: "wait_confirmations", own_lock: leg("lataris", LOCK_TX, 3, 10) }),
  deposit: sellBtc("deposit", {
    state: "accepted",
    step: 1,
    next: "send_deposit",
    deposit: { address: DEPOSIT, ...amounts("at_least", "0.002"), ...amounts("received", "0.0005") },
    fund_by_in: 552,
    // BTC already reached the deposit address: only the swap moves it on, so it cannot be called off.
    can_cancel: false,
  }),
  "maker-wait": sellLtr("maker-wait", { state: "locked", step: 2, next: "wait_maker_lock", own_lock: leg("lataris", LOCK_TX, 12, 10) }),
  "maker-locked": sellLtr("maker-locked", { own_lock: leg("lataris", LOCK_TX, 46, 10), maker_lock: leg("bitcoin", MAKER_TX, 1, 2) }),
  claiming: sellLtr("claiming", {
    state: "claiming",
    step: 3,
    next: "wait_claim",
    own_lock: leg("lataris", LOCK_TX, 58, 10),
    maker_lock: leg("bitcoin", MAKER_TX, 2, 2),
    claim: { ...leg("bitcoin", CLAIM_TX, 0, 1), to: BTC_ADDR },
    claim_window_in: 9_000,
  }),
  done: sellLtr("done", {
    state: "done",
    step: 3,
    next: "none",
    own_lock: leg("lataris", LOCK_TX, 70, 10),
    maker_lock: leg("bitcoin", MAKER_TX, 4, 2),
    claim: { ...leg("bitcoin", CLAIM_TX, 1, 1), to: BTC_ADDR },
    refund_in: 0,
  }),
  "refund-pending": sellLtr("refund-pending", {
    state: "refund_pending",
    step: 2,
    next: "wait_refund_time",
    own_lock: leg("lataris", LOCK_TX, 46, 10),
    refund_in: 10_920,
  }),
  refunding: sellLtr("refunding", {
    state: "refunding",
    step: 2,
    next: "wait_refund",
    own_lock: leg("lataris", LOCK_TX, 760, 10),
    refund: leg("lataris", REFUND_TX, 2, 10),
    refund_open: true,
    refund_in: 0,
  }),
  refunded: sellLtr("refunded", {
    state: "refunded",
    step: 2,
    next: "none",
    own_lock: leg("lataris", LOCK_TX, 790, 10),
    refund: leg("lataris", REFUND_TX, 12, 10),
    refund_open: true,
    refund_in: 0,
  }),
  // The maker took the coins with x and its own back before the claim was mined.
  lost: sellLtr("lost", {
    state: "lost",
    step: 3,
    next: "none",
    own_lock: leg("lataris", LOCK_TX, 790, 10),
    maker_lock: leg("bitcoin", MAKER_TX, 40, 2),
    refund_open: true,
    refund_in: 0,
  }),
  abandoned: sellLtr("abandoned", { state: "abandoned", step: 1, next: "none", refund_in: 0 }),
  attention: sellLtr("attention", {
    next: "unlock",
    own_lock: leg("lataris", LOCK_TX, 46, 10),
    maker_lock: leg("bitcoin", MAKER_TX, 1, 2),
    keys_in_memory: false,
    attention: [
      { code: "sources_disagree", detail: "esplora-a tip 201345, esplora-b tip 201349" },
      { code: "maker_late", detail: "" },
    ],
  }),
  // A refund that came back to the deposit address, and what a person can do about it: move it to an address of their own.
  "deposit-left": sellBtc("deposit-left", {
    state: "refunded",
    step: 2,
    next: "none",
    own_lock: leg("bitcoin", BTC_LOCK_TX, 6, 2),
    refund: leg("bitcoin", REFUND_TX, 3, 1),
    refund_open: true,
    refund_in: 0,
    deposit_left: { address: DEPOSIT, ...amounts("total", "0.002"), ...amounts("sweepable", "0.002"), held: null },
    can_sweep: true,
  }),
  // A swap that stopped before the lock, with Bitcoin at its deposit address (one part confirmed, one not yet).
  "abandoned-deposit": sellBtc("abandoned-deposit", {
    state: "abandoned",
    step: 1,
    next: "none",
    refund_in: 0,
    deposit_left: { address: DEPOSIT, ...amounts("total", "0.0005"), ...amounts("sweepable", "0.0003"), held: "unconfirmed" },
    can_sweep: true,
  }),
  "refund-btc": sellBtc("refund-btc", {
    state: "refund_pending",
    step: 2,
    next: "wait_refund_time",
    own_lock: leg("bitcoin", BTC_LOCK_TX, 6, 2),
    refund_open: true,
    refund_in: 0,
    can_refund_now: true,
    keys_in_memory: false,
    restored: true,
    created: null,
    attention: [{ code: "refund_stuck", detail: "refund at 2 sat/vB, 3 blocks without a confirmation" }],
  }),
};

/** The words each state's page says beside its heading. */
const LAMP: Record<string, string> = {
  accepted: "In progress · step 1 of 3",
  "own-lock": "In progress · step 1 of 3",
  deposit: "In progress · step 1 of 3",
  "maker-wait": "In progress · step 2 of 3",
  "maker-locked": "In progress · step 2 of 3",
  claiming: "In progress · step 3 of 3",
  done: en["swap.done"],
  "refund-pending": en["swap.refund_pending"],
  refunding: en["swap.refunding"],
  refunded: en["swap.refunded"],
  lost: en["swap.lost"],
  abandoned: en["swap.stopped"],
  "abandoned-deposit": en["swap.stopped"],
  "deposit-left": en["swap.refunded"],
  attention: en["swap.needs_attention"],
  "refund-btc": en["swap.needs_attention"],
};

const ALL_CODES = [
  "sources_disagree",
  "tip_stale",
  "waiting_for_deposit",
  "maker_late",
  "not_sent",
  "lock_spent",
  "unlock_needed",
  "clock_off",
  "refund_stuck",
  "unattached_funds",
  "other",
] as const;

// ---------------------------------------------------------------------------------------------------
// The mocked wallet service
// ---------------------------------------------------------------------------------------------------

function handlers(over: Record<string, Handler>): Record<string, Handler> {
  return {
    getwalletinfo: () => walletInfo(),
    getbalances: () => BALANCES,
    getswapinfo: () => swapInfo(),
    getswapquotes: (p) => quotesFor(p),
    startswap: () => ({ id: "accepted", state: "accepted" }),
    getswap: (p) => {
      const s = SWAPS[String(p.id)];
      if (!s) throw new RpcError(-8, "no swap with this id");
      return s;
    },
    listswaps: () => Object.values(SWAPS),
    cancelswap: () => ({ state: "abandoned" }),
    refundswap: () => ({ state: "refunding" }),
    restoreswaps: () => ({
      restored: 2,
      deposits: [
        { address: DEPOSIT, ...amounts("value", "0.002"), attached: true },
        { address: "tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2mkd5j9", ...amounts("value", "0.0004"), attached: false },
      ],
    }),
    addswapmaker: (p) => ({ name: p.name ?? "Maker", url: p.url, source: "added" }),
    removeswapmaker: () => null,
    ...over,
  };
}

/** Answer the app's /api from fixtures (with `over` replacing any method); the calls made, in order. */
async function mock(page: Page, over: Record<string, Handler> = {}) {
  const calls: { method: string; params: Json }[] = [];
  const h = handlers(over);
  await page.addInitScript((key) => window.sessionStorage.setItem(key, "csrf-swap-e2e"), CSRF_KEY);
  await page.route("**/api/session", (route) => route.fulfill({ json: { network: "regtest" } }));
  await page.route("**/api/rpc", async (route) => {
    const req = route.request().postDataJSON() as { id: number; method: string; params: unknown };
    const params = (req.params && !Array.isArray(req.params) ? req.params : {}) as Json;
    calls.push({ method: req.method, params });
    try {
      const f = h[req.method];
      if (!f) throw new RpcError(-32601, "Method not found");
      await route.fulfill({ json: { jsonrpc: "2.0", id: req.id, result: await f(params) } });
    } catch (e) {
      if (!(e instanceof RpcError)) throw e;
      await route.fulfill({ json: { jsonrpc: "2.0", id: req.id, error: { code: e.code, message: e.message, ...(e.data ? { data: e.data } : {}) } } });
    }
  });
  return calls;
}

const called = (calls: { method: string }[], method: string) => calls.filter((c) => c.method === method);

// ---------------------------------------------------------------------------------------------------
// Checks every screen gets (from e2e/harness.ts)
// ---------------------------------------------------------------------------------------------------

/** No WCAG 2.2 A/AA violations axe can detect. */
async function accessible(page: Page) {
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`)).toEqual([]);
}

/** Nothing wider than the viewport, nor spilling out of its box. */
async function fitsWidth(page: Page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
  const spilled = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".card, .panel, .fact, .notice, .ledger-row, .figure, .choice, .track-step")]
      .filter((el) => el.scrollWidth > el.clientWidth + 1)
      .map((el) => el.textContent?.slice(0, 60)),
  );
  expect(spilled).toEqual([]);
}

/** The rail keeps one line, and its links and the page's buttons are 44 px targets. */
async function targets(page: Page) {
  const rail = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".app-rail .nav a")].map((a) => ({ top: a.offsetTop, h: a.getBoundingClientRect().height, w: a.getBoundingClientRect().width })),
  );
  expect(new Set(rail.map((r) => r.top)).size).toBe(1);
  expect(rail.filter((r) => r.h < 44 || r.w < 44)).toEqual([]);
  const small = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".subnav a, main button, main a.button")]
      .filter((el) => el.offsetParent !== null)
      .map((el) => ({ text: el.textContent?.trim().slice(0, 30), h: el.getBoundingClientRect().height, w: el.getBoundingClientRect().width }))
      .filter((r) => r.h < 44 || r.w < 44),
  );
  expect(small).toEqual([]);
}

async function screen(page: Page, name: string) {
  await page.evaluate(() => document.fonts.ready);
  await fitsWidth(page);
  await targets(page);
  await accessible(page);
  if (SHOTS) await page.screenshot({ path: path.join(SHOTS, `${name}-${test.info().project.name}.png`), fullPage: true });
}

/** Type the comp's swap on New swap and wait for the quotes. */
async function fillComp(page: Page) {
  await page.getByLabel(en["swap.you_pay"], { exact: true }).fill("800");
  await page.getByLabel(en["swap.your_bitcoin_address"]).fill(BTC_ADDR);
  await expect(page.locator(".quote").first()).toContainText("Halden");
}

// ---------------------------------------------------------------------------------------------------
// Behaviour
// ---------------------------------------------------------------------------------------------------

test("@flow the Swap group sits between Receive and History, with its two pages", async ({ page }) => {
  await mock(page);
  await page.goto("/swap");
  await expect(page.getByRole("heading", { level: 1, name: en["swap.swap"] })).toBeVisible();
  const main = page.getByRole("navigation", { name: "Main" });
  await expect(main.getByRole("link")).toHaveText(["Overview", "Send", "Receive", "Swap", "History", "Settings"]);
  await expect(main.getByRole("link", { name: "Swap" })).toHaveAttribute("aria-current", "page");
  const sub = page.getByRole("navigation", { name: /Swap/ }).last();
  await expect(sub.getByRole("link")).toHaveText([en["swap.new_swap"], en["swap.your_swaps"]]);
  await page.goto("/swaps/maker-locked");
  await expect(sub.getByRole("link", { name: en["swap.your_swaps"] })).toHaveAttribute("aria-current", "page");
});

test("@flow the Swap group is left out when swaps are not available, and the page says why", async ({ page }) => {
  await mock(page, { getswapinfo: () => swapInfo({ available: false, reason: "no_bitcoin_sources" }) });
  await page.goto("/swap");
  await expect(page.getByText(en["swap.swaps_need_a_way_to_read_the_bitcoin"])).toBeVisible();
  const main = page.getByRole("navigation", { name: "Main" });
  await expect(main.getByRole("link")).toHaveText(["Overview", "Send", "Receive", "History", "Settings"]);
  await expect(page.locator(".app-rail .nav")).toHaveAttribute("data-groups", "5");
  await page.goto("/swaps");
  await expect(page.getByText(en["swap.swaps_need_a_way_to_read_the_bitcoin"])).toBeVisible();
});

test("@flow the Swap group is left out when the service does not answer getswapinfo", async ({ page }) => {
  await mock(page, {
    getswapinfo: () => {
      throw new RpcError(-32601, "Method not found");
    },
  });
  await page.goto("/swaps");
  await expect(page.getByRole("heading", { level: 1, name: en["swap.your_swaps"] })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link")).toHaveText(["Overview", "Send", "Receive", "History", "Settings"]);
});

test("@flow quotes: best first, the chosen one's ledger beside, refusals under the list", async ({ page }) => {
  const calls = await mock(page, {
    getswapquotes: (p) => quotesFor(p, [{ maker: OSPREY, error: "refused: network tip is stale" }]),
  });
  await page.goto("/swap");
  await expect(page.getByText(en["swap.enter_an_amount_to_see_the_quotes"])).toBeVisible();
  await fillComp(page);
  expect(called(calls, "getswapquotes").at(-1)?.params).toEqual({ direction: "sell_ltr_for_btc", amount: "800" });
  const rows = page.locator(".quote");
  await expect(rows.locator(".q-name")).toHaveText(["Halden", "Testnet maker", "Kestrel"]);
  await expect(rows.locator(".q-src")).toHaveText([en["swap.added_by_you"], en["swap.from_the_maker_list"], en["swap.from_the_maker_list"]]);
  await expect(rows.first().getByRole("radio")).toBeChecked();
  await expect(rows.first().locator(".q-eff")).toContainText(/1\sBTC = 417334\sLTR/);
  await expect(rows.first().locator(".q-time")).toHaveText(/^0:(4[01]|3\d)$/);

  const summary = page.locator(".summary");
  await expect(summary.getByRole("heading")).toHaveText("Halden’s quote");
  const row = (label: string) => summary.locator(".ledger-row", { has: page.locator("dt", { hasText: label }) }).locator("dd");
  await expect(row(en["swap.you_pay"])).toHaveText(/^800\.00000000\sLTR$/);
  await expect(row("Lataris network fee")).toHaveText(/^0\.00005420\sLTR$/);
  await expect(row("Halden locks")).toHaveText(/^0\.00192933\sBTC$/);
  await expect(row("Bitcoin network fee")).toHaveText(/^−0\.00001240\sBTC$/);
  await expect(summary.locator(".ledger-total dd")).toHaveText(/^0\.00191693\sBTC$/);
  await expect(summary.locator(".eff-value")).toHaveText(/1\sBTC = 417334\sLTR/);
  await expect(summary.locator(".quote-clock")).toContainText("Quote expires in 0:");
  await expect(page.getByLabel(en["swap.you_get_after_fees"])).toHaveValue("0.001 916 93");
  await expect(summary.locator(".how li")).toHaveText(["01You lock 800 LTR.", "02Halden locks the Bitcoin.", "03Your wallet claims it."]);
  await expect(summary.getByText("If Halden never locks, your LTR come back by themselves after 12 hours.", { exact: false })).toBeVisible();
  await expect(page.locator(".quote-errors")).toHaveText(`Osprey sent no quote: ${en["swap.refused_a_network_has_had_no_new_block"]}`);

  await rows.nth(2).click();
  await expect(summary.getByRole("heading")).toHaveText("Kestrel’s quote");
  await expect(page.getByLabel(en["swap.you_get_after_fees"])).toHaveValue("0.001 906 52");
  // One key tag on the view.
  await expect(page.locator("main .key-tag, main .button-primary")).toHaveCount(1);
});

test("@flow the chosen quote runs out: the wallet asks the makers again by itself", async ({ page }) => {
  let asked = 0;
  await mock(page, {
    getswapquotes: (p) => {
      asked += 1;
      const q = quotesFor(p);
      const list = q.quotes as Json[];
      const halden = list.find((x) => (x.maker as Json).name === "Halden") as Json;
      if (asked === 1) Object.assign(halden, { expires_in: 2, expires: NOW + 2 });
      else Object.assign(halden, amounts("get", "0.001917"));
      return q;
    },
  });
  await page.goto("/swap");
  await fillComp(page);
  await expect(page.locator(".summary .ledger-total dd")).toHaveText(/^0\.00191693\sBTC$/);
  await expect(page.locator(".summary .ledger-total dd")).toHaveText(/^0\.00191700\sBTC$/, { timeout: 15_000 });
  expect(asked).toBeGreaterThanOrEqual(2);
  await expect(page.locator(".summary .quote-clock")).toContainText("Quote expires in 0:");
});

test("@flow start: the Bitcoin address is checked, then the swap starts and its page opens", async ({ page }) => {
  const calls = await mock(page);
  await page.goto("/swap");
  await fillComp(page);
  const address = page.getByLabel(en["swap.your_bitcoin_address"]);
  await address.fill("bc1qpvc9275lcn5suv6c0k3v0mq3xedcpfw23sk8fk");
  await page.getByRole("button", { name: en["swap.start_the_swap"] }).click();
  await expect(page.getByText("Use a Bitcoin address that starts with tb1.")).toBeVisible();
  await expect(address).toBeFocused();
  await address.fill("tb1qpvc9275lcn5suv6c0k3v0mq3xedcpfw2mkd5j8");
  await page.getByRole("button", { name: en["swap.start_the_swap"] }).click();
  await expect(page.getByText(en["swap.that_is_not_a_bitcoin_address"])).toBeVisible();
  expect(called(calls, "startswap")).toHaveLength(0);

  await address.fill(BTC_ADDR);
  await page.getByRole("button", { name: en["swap.start_the_swap"] }).click();
  await expect(page).toHaveURL(/\/swaps\/accepted$/);
  expect(called(calls, "startswap")[0]?.params).toEqual({
    quote: { bytes: "0a6", signature: "0c0d" },
    maker_url: HALDEN.url,
    btc_address: BTC_ADDR,
  });
  await expect(page.getByRole("heading", { level: 1, name: "800 LTR for Bitcoin" })).toBeVisible();
});

test("@flow start refused: an unlock is asked for; an expired quote is asked for again", async ({ page }) => {
  let refusal: RpcError = new RpcError(-13, "the wallet is locked");
  const calls = await mock(page, {
    startswap: () => {
      throw refusal;
    },
  });
  await page.goto("/swap");
  await fillComp(page);
  await page.getByRole("button", { name: en["swap.start_the_swap"] }).click();
  const alert = page.locator(".summary [role=alert]");
  await expect(alert).toContainText(en["swap.unlock_the_wallet_first"]);
  await expect(alert.getByRole("link", { name: en["swap.unlock"] })).toHaveAttribute("href", "/unlock");

  refusal = new RpcError(-8, "the quote has expired");
  const before = called(calls, "getswapquotes").length;
  await page.getByRole("button", { name: en["swap.start_the_swap"] }).click();
  await expect(alert).toHaveText(en["swap.that_quote_expired_the_wallet_asked_again"]);
  await expect.poll(() => called(calls, "getswapquotes").length).toBeGreaterThan(before);
});

test("@flow a locked wallet: the key tag is the way to unlock", async ({ page }) => {
  await mock(page, { getwalletinfo: () => walletInfo(true), getswapinfo: () => swapInfo({ locked: true }) });
  await page.goto("/swap");
  await fillComp(page);
  await expect(page.getByRole("button", { name: en["swap.start_the_swap"] })).toHaveCount(0);
  await expect(page.locator("main").getByRole("link", { name: en["swap.unlock_to_start_the_swap"] })).toHaveAttribute("href", "/unlock");
  await expect(page.getByText(en["swap.starting_a_swap_needs_the_wallet_unlocked"])).toBeVisible();
});

test("@flow selling Bitcoin: no address asked; then the deposit address and its QR code on step 1", async ({ page }) => {
  const calls = await mock(page);
  await page.goto("/swap");
  await page.getByRole("button", { name: en["swap.swap_the_sides_pay_bitcoin_get_ltr"] }).click();
  await page.getByLabel(en["swap.you_pay"], { exact: true }).fill("0.002");
  await expect(page.getByLabel(en["swap.your_bitcoin_address"])).toHaveCount(0);
  await expect(page.locator(".unit").first()).toHaveText("BTC");
  await expect(page.getByText(en["swap.you_send_it_from_any_bitcoin_wallet"])).toBeVisible();
  await expect(page.locator(".quote").first()).toContainText("Halden");
  expect(called(calls, "getswapquotes").at(-1)?.params.direction).toBe("sell_btc_for_ltr");
  await expect(page.locator(".summary .ledger-total dd")).toHaveText(/^828\.29994580\sLTR$/);

  await page.goto("/swaps/deposit");
  await expect(page.getByRole("heading", { level: 1, name: "0.002 BTC for LTR" })).toBeVisible();
  const step = page.locator(".track-step.is-now");
  await expect(step).toContainText(/Send at least 0\.002\sBTC to this address, from any Bitcoin wallet\./);
  await expect(step.getByRole("img", { name: `QR code of the deposit address ${DEPOSIT}` })).toBeVisible();
  await expect(step.locator(".deposit-address")).toContainText(DEPOSIT.slice(0, 4));
  const row = (label: string) => step.locator(".ledger-row", { has: page.locator("dt", { hasText: label }) }).locator("dd");
  await expect(row(en["swap.send_at_least"])).toHaveText(/^0\.00200000\sBTC$/);
  await expect(row(en["swap.received_so_far"])).toHaveText(/^0\.00050000\sBTC$/);
  await expect(row(en["swap.time_left"])).toHaveText(/^9 min \d+ s$/);
});

test("@flow every state: its heading, its word and lamp, both legs and what comes next", async ({ page }) => {
  await mock(page);
  for (const [id, word] of Object.entries(LAMP)) {
    await page.goto(`/swaps/${id}`);
    const s = SWAPS[id] as Json;
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(s.direction === "sell_ltr_for_btc" ? "800 LTR for Bitcoin" : "0.002 BTC for LTR");
    await expect(page.locator(".swap-state .status")).toHaveText(word);
    await expect(page.locator(".swap-state .node-glyph")).toHaveCount(1);
    const titles = await page.locator(".track-title").allInnerTexts();
    const refund = String(s.state).startsWith("refund");
    expect(titles.length, id).toBe(refund ? (s.maker_lock ? 3 : 2) : 3);
    if (refund) expect(titles.at(-1), id).toMatch(/^Refund/);
    // No key tag on a swap under way: there is nothing to do.
    await expect(page.locator("main .key-tag, main .button-primary")).toHaveCount(0);
  }
  await page.goto("/swaps/maker-locked");
  await expect(page.locator(".track-step.is-done")).toContainText(/You locked 800\sLTR for Halden\./);
  await expect(page.locator(".track-step.is-done")).toContainText("46 confirmations");
  await expect(page.locator(".track-step.is-done .hash")).toContainText("81fbbbe1");
  const now = page.locator(".track-step.is-now");
  await expect(now).toContainText(/Halden locked 0\.00192933\sBTC for you\./);
  await expect(now).toContainText("1 of 2 confirmations on Bitcoin");
  await expect(now).toContainText("about 10 minutes more");
  await expect(now.getByRole("meter", { name: "Confirmations on Bitcoin" })).toHaveAttribute("aria-valuenow", "1");
  await expect(page.locator(".track-step").last()).toContainText("By itself, once Halden’s lock has 2 confirmations. Halden then takes the LTR.");
  await expect(page.locator(".refund-plate h2")).toHaveText(/^Automatic refund in\s*23\s*h\s*14\s*min$/);
  await expect(page.getByText(en["swap.you_can_close_this_page"])).toBeVisible();

  await page.goto("/swaps/maker-wait");
  await expect(page.locator(".track-step.is-now")).toContainText(/Halden has 2\d min \d+ s left to lock\./);
  await page.goto("/swaps/claiming");
  await expect(page.locator(".refund-plate h2")).toContainText(en["swap.time_left_to_claim"]);
  await expect(page.getByText(en["swap.keep_the_wallet_open_until_the_claim"])).toBeVisible();
  await page.goto("/swaps/done");
  await expect(page.locator(".refund-plate h2")).toHaveText(/^Claimed\s*0\.00192933\s*BTC$/);
  await page.goto("/swaps/refund-pending");
  await expect(page.locator(".refund-plate h2")).toHaveText(/^Refund opens in\s*3\s*h\s*2\s*min$/);
  await page.goto("/swaps/refunded");
  await expect(page.locator(".track-step").last()).toContainText(/Your 800\sLTR came back to this wallet\./);
  await page.goto("/swaps/abandoned");
  await expect(page.getByText(en["swap.this_swap_stopped_before_your_coins_were_locked"])).toBeVisible();
  await page.goto("/swaps/refund-btc");
  await expect(page.getByText(en["swap.unlock_the_wallet_so_it_can_raise_the_fee"])).toBeVisible();
  await expect(page.locator(".run-ledger")).toContainText(en["swap.in_the_recovery_words"]);
});

test("@flow needs attention: each code in its own words, the service's detail in a disclosure", async ({ page }) => {
  await mock(page, {
    getswap: (p) =>
      p.id === "all-codes"
        ? sellLtr("all-codes", {
            own_lock: leg("lataris", LOCK_TX, 46, 10),
            attention: ALL_CODES.map((code) => ({ code, detail: code === "clock_off" ? "device clock 14 min ahead" : "" })),
          })
        : SWAPS[String(p.id)],
  });
  await page.goto("/swaps/all-codes");
  const notices = page.locator(".swap-attention");
  await expect(notices).toHaveCount(ALL_CODES.length);
  for (const code of ALL_CODES) {
    const catalogue: Record<string, string> = en;
    const words = code === "unlock_needed" ? en["swap.unlock_the_wallet_to_continue_this_swap"] : (catalogue[`swap.attention_${code}`] ?? "").replace("{maker}", "Halden");
    await expect(notices.filter({ hasText: words })).toHaveCount(1);
  }
  const clock = notices.filter({ hasText: en["swap.attention_clock_off"] });
  await expect(clock.getByText("device clock 14 min ahead")).toBeHidden();
  await clock.getByText(en["swap.details"]).click();
  await expect(clock.getByText("device clock 14 min ahead")).toBeVisible();

  await page.goto("/swaps/attention");
  await expect(page.locator(".swap-notices .notice-warn").first()).toContainText(en["swap.unlock_the_wallet_to_continue_this_swap"]);
  await expect(page.locator(".swap-notices").getByRole("link", { name: en["swap.unlock"] })).toHaveAttribute("href", "/unlock");
});

test("@flow cancel and refund now: shown only when the service allows them; cancel asks first", async ({ page }) => {
  const calls = await mock(page);
  await page.goto("/swaps/maker-locked");
  await expect(page.locator(".swap-run h2").first()).toBeAttached();
  await expect(page.getByRole("button", { name: en["swap.cancel_this_swap"] })).toHaveCount(0);
  await expect(page.getByRole("button", { name: en["swap.refund_now"] })).toHaveCount(0);

  await page.goto("/swaps/accepted");
  await page.getByRole("button", { name: en["swap.cancel_this_swap"] }).click();
  await expect(page.getByText(en["swap.cancel_this_swap_nothing_is_locked_yet"])).toBeVisible();
  await expect(page.getByRole("button", { name: en["swap.keep_the_swap"] })).toBeFocused();
  await page.getByRole("button", { name: en["swap.keep_the_swap"] }).click();
  expect(called(calls, "cancelswap")).toHaveLength(0);
  await page.getByRole("button", { name: en["swap.cancel_this_swap"] }).click();
  await page.getByRole("button", { name: en["swap.cancel_the_swap"] }).click();
  await expect.poll(() => called(calls, "cancelswap").map((c) => c.params)).toEqual([{ id: "accepted" }]);

  await page.goto("/swaps/refund-btc");
  await expect(page.getByRole("button", { name: en["swap.cancel_this_swap"] })).toHaveCount(0);
  await page.getByRole("button", { name: en["swap.refund_now"] }).click();
  await expect.poll(() => called(calls, "refundswap").map((c) => c.params)).toEqual([{ id: "refund-btc" }]);
});

test("@flow the sweep screen: shown only when the service says something can be moved; the stopped swap's sentence names the coins", async ({ page }) => {
  await mock(page);
  await page.goto("/swaps/maker-locked");
  await expect(page.locator(".swap-run h2").first()).toBeAttached();
  await expect(page.locator(".sweep")).toHaveCount(0);
  await page.goto("/swaps/refunded");
  await expect(page.locator(".track-step").last()).toContainText("came back");
  await expect(page.locator(".sweep")).toHaveCount(0);

  await page.goto("/swaps/deposit-left");
  const panel = page.locator(".sweep");
  await expect(panel.getByRole("heading", { name: en["swap.sweep_title"] })).toBeVisible();
  await expect(panel).toContainText(/0\.002\sBTC can be moved to a Bitcoin address of your own\./);

  // Stopped before the lock, with Bitcoin at the deposit address: the sentence says it is still there and is the person's.
  await page.goto("/swaps/abandoned-deposit");
  await expect(page.getByText(en["swap.this_swap_stopped_with_coins_at_the_deposit"])).toBeVisible();
  await expect(page.getByText(en["swap.this_swap_stopped_before_your_coins_were_locked"])).toHaveCount(0);
  await expect(page.locator(".sweep")).toContainText(/0\.0003\sBTC can be moved/);
  await expect(page.locator(".sweep")).toContainText(/0\.0002\sBTC more cannot be moved yet: some of it is not confirmed\./);
  // With nothing at the address the old sentence stays.
  await page.goto("/swaps/abandoned");
  await expect(page.getByText(en["swap.this_swap_stopped_before_your_coins_were_locked"])).toBeVisible();
});

test("@flow sweep: the address is checked, the check shows amount, address and the fee honestly, then it is sent and the result stays", async ({ page }) => {
  let swept = false;
  const calls = await mock(page, {
    getswap: (p) => {
      const s = SWAPS[String(p.id)] as Json;
      // Once the sweep is sent the coins are no longer movable: the screen keeps the result.
      return p.id === "deposit-left" && swept ? { ...s, can_sweep: false, deposit_left: { ...(s.deposit_left as Json), held: "sweep_pending", ...amounts("sweepable", "0") } } : s;
    },
    sweepswapdeposit: () => {
      swept = true;
      return { txid: BTC_LOCK_TX, ...amounts("amount", "0.00198"), ...amounts("fee", "0.00002"), sent: true, again: false, not_sent: null };
    },
  });
  await page.goto("/swaps/deposit-left");
  const panel = page.locator(".sweep");
  const field = panel.getByLabel(en["swap.your_bitcoin_address"]);
  // An address of another network is refused where the field is; nothing is asked of the service.
  await field.fill("bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq");
  await panel.getByRole("button", { name: en["swap.sweep_review"] }).click();
  await expect(panel.getByText("Use a Bitcoin address that starts with tb1.")).toBeVisible();
  await expect(panel.getByRole("group")).toHaveCount(0);

  await field.fill(` ${BTC_ADDR.toUpperCase()} `);
  await panel.getByRole("button", { name: en["swap.sweep_review"] }).click();
  const check = panel.getByRole("group", { name: en["swap.sweep_check_title"] });
  await expect(check).toBeVisible();
  await expect(check).toContainText("0.00200000");
  await expect(check.locator(".hash")).toHaveText(new RegExp(BTC_ADDR.replace(/(.{4})/g, "$1\\s*")));
  await expect(check).toContainText(en["swap.sweep_fee_text"]);
  await expect(check).toContainText(en["swap.sweep_final"]);
  await expect(check.getByRole("button", { name: en["swap.sweep_back"] })).toBeFocused();
  expect(called(calls, "sweepswapdeposit")).toHaveLength(0);

  // Back keeps what was typed; checking again and sending asks the service once, with the address in lower case.
  await check.getByRole("button", { name: en["swap.sweep_back"] }).click();
  await expect(field).toHaveValue(` ${BTC_ADDR.toUpperCase()} `);
  await panel.getByRole("button", { name: en["swap.sweep_review"] }).click();
  await panel.getByRole("button", { name: en["swap.sweep_send"] }).click();
  await expect.poll(() => called(calls, "sweepswapdeposit").map((c) => c.params)).toEqual([{ id: "deposit-left", btc_address: BTC_ADDR }]);
  await expect(panel.getByText(en["swap.sweep_sent"])).toBeVisible();
  await expect(panel).toContainText("0.00198000");
  await expect(panel).toContainText("0.00002000");
  await expect(panel.locator(".hash", { hasText: BTC_LOCK_TX.slice(0, 8) })).toBeVisible();
  // The coins are no longer movable (the page reads the swap again), yet the result stays and the form is gone.
  await expect.poll(() => called(calls, "getswap").length).toBeGreaterThan(1);
  await expect(panel.getByText(en["swap.sweep_sent"])).toBeVisible();
  await expect(panel.getByRole("button", { name: en["swap.sweep_review"] })).toHaveCount(0);
});

test("@flow sweep failures: a locked wallet, a wallet unlocked elsewhere, dust, the fee cap, a wrong network's address, servers that disagree", async ({ page }) => {
  let failure: RpcError | null = null;
  const calls = await mock(page, {
    sweepswapdeposit: () => {
      if (failure) throw failure;
      return { txid: BTC_LOCK_TX, ...amounts("amount", "0.00198"), ...amounts("fee", "0.00002"), sent: true, again: false, not_sent: null };
    },
  });
  await page.goto("/swaps/deposit-left");
  const panel = page.locator(".sweep");
  const attempt = async (e: RpcError) => {
    failure = e;
    await panel.getByLabel(en["swap.your_bitcoin_address"]).fill(BTC_ADDR);
    await panel.getByRole("button", { name: en["swap.sweep_review"] }).click();
    await panel.getByRole("button", { name: en["swap.sweep_send"] }).click();
    await expect(panel.getByRole("alert")).toBeVisible();
  };
  await attempt(new RpcError(-13, "unlock the wallet to move a swap's deposit", { reason: "wallet_locked" }));
  await expect(panel.getByRole("alert")).toContainText(en["swap.unlock_the_wallet_first"]);
  await expect(panel.getByRole("alert").getByRole("link", { name: en["swap.unlock"] })).toHaveAttribute("href", "/unlock");
  // The check stays, so a second try is one click.
  const send = panel.getByRole("button", { name: en["swap.sweep_send"] });
  const again = async (e: RpcError) => {
    failure = e;
    await send.click();
  };
  await again(new RpcError(-13, "unlocked elsewhere", { reason: "unlocked_elsewhere" }));
  await expect(panel.getByRole("alert")).toContainText(en["err.unlocked_elsewhere"]);
  await again(new RpcError(-4, "42000 sats less a fee of 100 would be dust: nothing worth moving", { reason: "swap_refused" }));
  await expect(panel.getByRole("alert")).toHaveText(en["swap.sweep_error_dust"]);
  await again(new RpcError(-4, "the fee would be 6000 sats, more than 5000 (10 % of the 50000 sats moved): choose a lower fee rate or wait", { reason: "swap_refused" }));
  await expect(panel.getByRole("alert")).toHaveText(en["swap.sweep_error_fee"]);
  await again(new RpcError(-8, "tb1x is not a Bitcoin address of this network (bc…)", { reason: "swap_bitcoin_address_invalid" }));
  await expect(panel.getByRole("alert")).toHaveText(en["err.swap_bitcoin_address_invalid"]);
  await again(new RpcError(-4, "sources disagree", { reason: "swap_sources_disagree" }));
  await expect(panel.getByRole("alert")).toHaveText(en["err.swap_sources_disagree"]);
  expect(called(calls, "sweepswapdeposit")).toHaveLength(6);
  // Going back or editing the address clears the failure.
  await panel.getByRole("button", { name: en["swap.sweep_back"] }).click();
  await expect(panel.getByRole("alert")).toHaveCount(0);
});

test("@flow sweep stored but not sent: the reason is shown and the same button sends it again", async ({ page }) => {
  let n = 0;
  const calls = await mock(page, {
    sweepswapdeposit: () => {
      n += 1;
      return n === 1
        ? { txid: BTC_LOCK_TX, ...amounts("amount", "0.00198"), ...amounts("fee", "0.00002"), sent: false, again: false, not_sent: "the node refused it: insufficient fee" }
        : { txid: BTC_LOCK_TX, ...amounts("amount", "0.00198"), ...amounts("fee", "0.00002"), sent: true, again: true, not_sent: null };
    },
  });
  await page.goto("/swaps/deposit-left");
  const panel = page.locator(".sweep");
  await panel.getByLabel(en["swap.your_bitcoin_address"]).fill(BTC_ADDR);
  await panel.getByRole("button", { name: en["swap.sweep_review"] }).click();
  await panel.getByRole("button", { name: en["swap.sweep_send"] }).click();
  await expect(panel).toContainText("saved but could not be sent now: the node refused it: insufficient fee.");
  await panel.getByRole("button", { name: en["swap.sweep_send_again"] }).click();
  await expect(panel.getByText(en["swap.sweep_sent_again"])).toBeVisible();
  expect(called(calls, "sweepswapdeposit").map((c) => c.params)).toEqual([
    { id: "deposit-left", btc_address: BTC_ADDR },
    { id: "deposit-left", btc_address: BTC_ADDR },
  ]);
});

test("@flow on the main network every pair is closed: the page says so, and the swaps already started stay reachable", async ({ page }) => {
  await mock(page, { getswapinfo: () => swapInfo({ network: "main", pairs: [{ ...BTC_PAIR, available: false, reason: "not_active" }] }) });
  await page.goto("/swap");
  await expect(page.getByText(en["swap.swaps_are_closed_on_the_main_network"])).toBeVisible();
  await expect(page.getByLabel(en["swap.you_pay"], { exact: true })).toHaveCount(0);
  await page.goto("/swaps");
  await expect(page.getByRole("table").locator("tbody tr").first()).toBeVisible();
  await page.goto("/");
  await expect(page.getByText(en["swap.swaps_are_closed_on_the_main_network"])).toBeVisible();
  await expect(page.getByRole("link", { name: en["swap.your_swaps"] }).last()).toHaveAttribute("href", "/swaps");
});

test("@flow your swaps: the list, the empty list, and finding swaps in the recovery words", async ({ page }) => {
  const calls = await mock(page);
  await page.goto("/swaps");
  const table = page.getByRole("table");
  await expect(table.locator("tbody tr")).toHaveCount(Object.keys(SWAPS).length);
  await expect(table.getByRole("link").first()).toHaveAttribute("href", "/swaps/accepted");
  await expect(table.locator("tbody tr", { hasText: en["swap.needs_attention"] })).toHaveCount(2);
  await page.getByRole("button", { name: en["swap.look_for_swaps_in_the_recovery_words"] }).click();
  await expect(page.getByText("Found 2 swaps.")).toBeVisible();
  await expect(page.getByText(en["swap.not_part_of_any_swap"])).toBeVisible();
  expect(called(calls, "restoreswaps")).toHaveLength(1);
  // The rows selling LTR: accepted, own-lock, maker-wait, maker-locked, …
  await table.getByRole("link", { name: "800 LTR for Bitcoin" }).nth(3).click();
  await expect(page).toHaveURL(/\/swaps\/maker-locked$/);

  await page.unrouteAll();
  await mock(page, { listswaps: () => [] });
  await page.goto("/swaps");
  await expect(page.getByText(en["swap.no_swaps_yet"])).toBeVisible();
  await expect(page.getByRole("link", { name: en["swap.start_a_swap"] })).toHaveAttribute("href", "/swap");
});

test("@flow add a maker: its address is checked, then it is added and the quotes asked again", async ({ page }) => {
  const calls = await mock(page);
  await page.goto("/swap");
  await fillComp(page);
  await page.getByRole("button", { name: en["swap.add_a_maker"] }).click();
  await page.getByLabel(en["swap.the_makers_address"]).fill("osprey.example");
  await page.getByRole("button", { name: en["swap.add_the_maker"] }).click();
  await expect(page.getByText(en["swap.enter_the_makers_address"])).toBeVisible();
  await page.getByLabel(en["swap.the_makers_address"]).fill("https://osprey.example");
  await page.getByLabel(en["swap.name_optional"]).fill("Osprey");
  const before = called(calls, "getswapquotes").length;
  await page.getByRole("button", { name: en["swap.add_the_maker"] }).click();
  await expect.poll(() => called(calls, "addswapmaker").map((c) => c.params)).toEqual([{ url: "https://osprey.example", name: "Osprey" }]);
  await expect.poll(() => called(calls, "getswapquotes").length).toBeGreaterThan(before);
  await expect(page.getByRole("button", { name: en["swap.add_a_maker"] })).toHaveAttribute("aria-expanded", "false");
});

test("@flow the pairs are the service's: one option plate for each pair it lists", async ({ page }) => {
  await mock(page, {
    getswapinfo: () =>
      swapInfo({
        pairs: [
          BTC_PAIR,
          { id: "eth", asset: "ETH", chain: "ethereum", available: false },
          { id: "usdt", asset: "USDT", chain: "ethereum", available: false },
          { id: "usdc", asset: "USDC", chain: "ethereum", available: false },
        ],
      }),
  });
  await page.goto("/swap");
  const pairs = page.getByRole("group", { name: en["swap.swap_ltr_with"] }).getByRole("radio");
  await expect(pairs).toHaveCount(4);
  await expect(page.locator(".pair-choices .choice")).toHaveText(["Bitcoin", "Ethereum", "USDTon Ethereum", "USDCon Ethereum"]);
  await expect(pairs.first()).toBeChecked();
  await expect(pairs.nth(1)).toBeDisabled();
});

// ---------------------------------------------------------------------------------------------------
// Every screen, in each project: axe, the width, the targets, and a screenshot
// ---------------------------------------------------------------------------------------------------

test("@view new swap", async ({ page }) => {
  await mock(page);
  await page.goto("/swap");
  await fillComp(page);
  await screen(page, "new-swap");
});

test("@view new swap, selling Bitcoin", async ({ page }) => {
  await mock(page);
  await page.goto("/swap");
  await page.getByRole("button", { name: en["swap.swap_the_sides_pay_bitcoin_get_ltr"] }).click();
  await page.getByLabel(en["swap.you_pay"], { exact: true }).fill("0.002");
  await expect(page.locator(".quote").first()).toContainText("Halden");
  await screen(page, "new-swap-btc");
});

test("@view new swap, with the four pairs of wave 3", async ({ page }) => {
  await mock(page, {
    getswapinfo: () =>
      swapInfo({
        pairs: [
          BTC_PAIR,
          { id: "eth", asset: "ETH", chain: "ethereum", available: false },
          { id: "usdt", asset: "USDT", chain: "ethereum", available: false },
          { id: "usdc", asset: "USDC", chain: "ethereum", available: false },
        ],
      }),
  });
  await page.goto("/swap");
  await fillComp(page);
  await screen(page, "new-swap-four-pairs");
});

test("@view swaps not available", async ({ page }) => {
  await mock(page, { getswapinfo: () => swapInfo({ available: false, reason: "no_bitcoin_sources" }) });
  await page.goto("/swap");
  await expect(page.getByText(en["swap.swaps_need_a_way_to_read_the_bitcoin"])).toBeVisible();
  await screen(page, "swap-unavailable");
});

test("@view swaps closed on the main network", async ({ page }) => {
  await mock(page, { getswapinfo: () => swapInfo({ network: "main", pairs: [{ ...BTC_PAIR, available: false, reason: "not_active" }] }) });
  await page.goto("/swap");
  await expect(page.getByText(en["swap.swaps_are_closed_on_the_main_network"])).toBeVisible();
  await screen(page, "swap-closed-main");
});

test("@view the sweep check", async ({ page }) => {
  await mock(page);
  await page.goto("/swaps/deposit-left");
  await page.locator(".sweep").getByLabel(en["swap.your_bitcoin_address"]).fill(BTC_ADDR);
  await page.locator(".sweep").getByRole("button", { name: en["swap.sweep_review"] }).click();
  await expect(page.getByRole("group", { name: en["swap.sweep_check_title"] })).toBeVisible();
  await screen(page, "swap-sweep-check");
});

test("@view your swaps", async ({ page }) => {
  await mock(page);
  await page.goto("/swaps");
  await expect(page.getByRole("table").locator("tbody tr").first()).toBeVisible();
  await screen(page, "your-swaps");
});

for (const id of Object.keys(SWAPS)) {
  test(`@view one swap: ${id}`, async ({ page }) => {
    await mock(page);
    await page.goto(`/swaps/${id}`);
    await expect(page.locator(".swap-state .status")).toHaveText(LAMP[id] ?? "");
    await screen(page, `swap-${id}`);
  });
}
