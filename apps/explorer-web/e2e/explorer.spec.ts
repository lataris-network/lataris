import { readFileSync } from "node:fs";
import AxeBuilder from "@axe-core/playwright";
import { formatCoins, formatNumber } from "@ltr/ui-kit";
import { expect, type Locator, type Page, test } from "@playwright/test";
import { ALL_ENDPOINTS, API_TEXT, GENERAL, REGION_CREDIT, WALLET_ERRORS, WALLET_LIMITS } from "../src/apidocs";
import { explorerCaughtUp, loadState, mine, pay, rpc } from "./harness";

const s = loadState();
test.use({ baseURL: s.explorer });

/** No WCAG 2.2 A/AA violations that axe can detect. */
async function accessible(page: Page) {
  const results = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    results.violations.map((v) => `${v.id} (${v.impact}): ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`),
  ).toEqual([]);
}

/** Nothing wider than the viewport (the layout reflows instead of scrolling sideways). */
async function fitsWidth(page: Page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
  // Nor does content spill out of its box (which the page width alone would not show).
  const spilled = await page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>(".stat, .card, .fact, .notice, .ledger-row")]
      .filter((el) => el.scrollWidth > el.clientWidth + 1)
      .map((el) => el.textContent?.slice(0, 60)),
  );
  expect(spilled).toEqual([]);
}

/** Coins as <Amount mode="ledger"> shows them in text: all 8 decimals and no group separator (the kit draws
 * the groups apart with spacing, so the text has none). */
function shownCoins(coins: string): string {
  const [whole = "0", frac = ""] = coins.split(".");
  return formatCoins(BigInt(whole) * 100_000_000n + BigInt(frac.padEnd(8, "0").slice(0, 8)), 8).replace(/\s/g, "");
}

/** A value in a ledger (the overview's network figures, the block page's header and contents). */
function ledger(within: Page | Locator, label: string) {
  const exact = label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  // The row filter is built from the page: an inner locator is matched inside each row, not from `within`.
  const page = "page" in within ? within.page() : within;
  return within.locator(".ledger-row").filter({ has: page.locator("dt", { hasText: new RegExp(`^${exact}$`) }) }).locator("dd");
}

/** The overview's figure: the tip height. Its digits are grouped by spacing, so its text is the plain number. */
function tipHeight(page: Page) {
  return page.locator(".overview-figure .figure-value");
}

test("overview shows the chain and the latest blocks", async ({ page }) => {
  const height = await explorerCaughtUp(s);
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await expect(tipHeight(page)).toHaveText(String(height));
  await expect(ledger(page, "Supply")).toContainText("LTR");
  // The strip of the last 60 blocks, described in words and with its table.
  const strip = page.getByRole("region", { name: /^The last \d+ blocks, placed by time$/ });
  await expect(strip).toBeVisible();
  await expect(page.getByText(/^The last \d+ blocks, [\d\s]+ to [\d\s]+, span /)).toBeVisible();
  await strip.getByText(/blocks as a table$/).click();
  await expect(strip.getByRole("rowheader").first()).toHaveText(String(height));
  const latest = page.getByRole("region", { name: "Latest blocks", exact: true });
  await expect(latest.getByRole("row")).toHaveCount(11); // header + 10 blocks
  await expect(latest.getByRole("rowheader").first()).toHaveText(String(height));
  await expect(page.getByText("Live updates on")).toBeVisible();
  // The server's notice and its operator line are not shown (the e2e explorer runs with --operator), and no
  // status line appears while the explorer has refused nothing.
  await expect(page.getByText(/Run by|operator is not named|one node’s view of the chain/)).toHaveCount(0);
  await expect(page.getByRole("complementary", { name: "Explorer status" })).toHaveCount(0);
  await expect(page.getByText(/pre-launch/i)).toHaveCount(0);
  await expect(page).toHaveTitle("Overview · Lataris Explorer");
  await fitsWidth(page);
  await accessible(page);
});

test("blocks list pages back through the chain", async ({ page }) => {
  const height = await explorerCaughtUp(s);
  await page.goto("/blocks");
  await expect(page.getByRole("heading", { level: 1, name: "Blocks" })).toBeVisible();
  const rows = page.getByRole("rowheader");
  await expect(rows).toHaveCount(20);
  await expect(rows.first()).toHaveText(String(height));
  await page.getByRole("navigation", { name: "Block pages" }).getByRole("link", { name: "Older" }).click();
  await expect(rows.first()).toHaveText(String(height - 20));
  await page.getByRole("navigation", { name: "Block pages" }).getByRole("link", { name: "Newer" }).click();
  await expect(rows.first()).toHaveText(String(height));
  await fitsWidth(page);
  await accessible(page);
});

test("block page: details, transactions, neighbours", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto(`/block/${s.payment.height}`);
  await expect(page.getByRole("heading", { level: 1, name: `Block ${s.payment.height}` })).toBeVisible();
  const txs = page.getByRole("region", { name: "Transactions", exact: true });
  await expect(txs.getByText("coinbase")).toBeVisible();
  await expect(txs.getByRole("link", { name: new RegExp(s.payment.txid.slice(0, 8)) })).toBeVisible();
  await expect(ledger(page, "Transactions")).toHaveText(/^\d+$/);
  await page.getByRole("link", { name: `← Block ${formatNumber(s.payment.height - 1)}` }).click();
  await expect(page.getByRole("heading", { level: 1, name: `Block ${s.payment.height - 1}` })).toBeVisible();
  // Focus moved to the new content after navigation.
  await expect(page.locator("#main")).toBeFocused();
  await fitsWidth(page);
  await accessible(page);
});

test("a payment: transaction page and both addresses", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto(`/tx/${s.payment.txid}`);
  await expect(page.getByRole("heading", { level: 1, name: "Transaction" })).toBeVisible();
  await expect(page.getByText(/confirmations?$/).first()).toBeVisible();
  await expect(page.getByText(s.payment.txid).first()).toBeVisible();
  const outputs = page.getByRole("list", { name: "Outputs" });
  const paid = outputs.getByRole("listitem").filter({ hasText: `${shownCoins(s.payment.amount)} LTR` });
  await expect(paid).toHaveCount(1);
  await fitsWidth(page);
  await accessible(page);

  await paid.getByRole("link").first().click();
  await expect(page).toHaveURL(new RegExp(`/address/${s.recipient}$`));
  await expect(page.getByRole("heading", { level: 1, name: "Address" })).toBeVisible();
  await expect(page.getByText(s.recipient)).toBeVisible();
  const txRows = page.getByRole("region", { name: "Transactions", exact: true }).getByRole("rowheader");
  await expect(txRows.filter({ hasText: s.payment.txid.slice(0, 8) })).toHaveCount(1);
  await fitsWidth(page);
  await accessible(page);
});

test("an address's history pages by cursor, older and back", async ({ page }) => {
  // The miner's address holds a coinbase per block: several pages, walked by the API's cursors.
  await explorerCaughtUp(s);
  await page.goto(`/address/${s.miner}`);
  const pager = page.getByRole("navigation", { name: "Transaction pages" });
  await expect(pager).toContainText(/Page 1 of \d+/);
  const firstRow = page.getByRole("region", { name: "Transactions", exact: true }).getByRole("rowheader").first();
  const newest = await firstRow.textContent();
  await pager.getByRole("link", { name: "Older" }).click();
  await expect(page).toHaveURL(/\?older=\d+\.\d+&page=1$/);
  await expect(pager).toContainText(/Page 2 of \d+/);
  await expect(firstRow).not.toHaveText(newest ?? "");
  await pager.getByRole("link", { name: "Newer" }).click();
  await expect(page).toHaveURL(/\?newer=\d+\.\d+&page=0$/);
  await expect(pager).toContainText(/Page 1 of \d+/);
  await expect(firstRow).toHaveText(newest ?? "");
  await expect(pager.getByRole("link", { name: "Newer" })).toHaveCount(0);
  await accessible(page);
});

test("search finds heights, hashes, transactions and addresses", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto("/");
  const box = page.getByRole("searchbox", { name: /Search by block height/ });

  await box.fill(String(s.payment.height));
  await box.press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: `Block ${s.payment.height}` })).toBeVisible();

  await box.fill(s.payment.txid.toUpperCase());
  await page.getByRole("button", { name: "Search" }).click();
  await expect(page).toHaveURL(new RegExp(`/tx/${s.payment.txid}$`));

  await box.fill(s.recipient);
  await box.press("Enter");
  await expect(page).toHaveURL(new RegExp(`/address/${s.recipient}$`));

  await box.fill("not a thing");
  await box.press("Enter");
  await expect(page.locator("#main").getByText(/^Nothing matches/)).toBeVisible();
  await accessible(page);
});

test("mempool and new blocks update live, without reloading", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto("/mempool");
  await expect(page.getByRole("heading", { level: 1, name: "Mempool" })).toBeVisible();
  await expect(page.getByText("Live updates on")).toBeVisible();
  const txid = await pay(s, s.recipient, "1.25");
  const newest = page.getByRole("region", { name: "Newest transactions", exact: true });
  await expect(newest.getByRole("rowheader").filter({ hasText: txid.slice(0, 8) })).toHaveCount(1);
  await fitsWidth(page);
  await accessible(page);

  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Overview" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  const height = await mine(s, 1);
  await expect(tipHeight(page)).toHaveText(String(height));
  await expect(page.getByTestId("announcer")).toHaveText(`New block ${height}`);
  // The payment confirmed and the mempool emptied.
  await expect(ledger(page, "Mempool")).toHaveText("0 txs");
  const tx = await (await page.request.get(`/api/tx/${txid}`)).json();
  expect(tx.status.block_height).toBe(height);
});

test("a reorganisation is followed live", async ({ page }) => {
  const height = await explorerCaughtUp(s);
  await page.goto("/");
  await expect(tipHeight(page)).toHaveText(String(height));
  const tip = await rpc<string>(s.node, "getbestblockhash");
  await rpc(s.node, "invalidateblock", [tip]);
  await expect(tipHeight(page)).toHaveText(String(height - 1));
  await expect(page.getByTestId("announcer")).toContainText(`Chain reorganised after block ${height - 1}`);
  const gone = await page.request.get(`/api/block/${tip}`);
  expect(gone.status()).toBe(404);
  await rpc(s.node, "reconsiderblock", [tip]);
  await expect(tipHeight(page)).toHaveText(String(height));
});

test("keyboard: skip link, navigation and search without a pointer", async ({ page, isMobile }) => {
  test.skip(isMobile, "keyboard navigation is a desktop concern");
  await page.goto("/");
  await expect(page.getByRole("heading", { level: 1, name: "Overview" })).toBeVisible();
  await page.keyboard.press("Tab");
  const skip = page.getByRole("link", { name: "Skip to content" });
  await expect(skip).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/#main$/);
  // From the top: brand, Overview, Blocks, Mempool, Insights, search box.
  await page.goto("/");
  const box = page.getByRole("searchbox");
  for (let i = 0; i < 10 && !(await box.evaluate((el) => el === document.activeElement)); i += 1) {
    await page.keyboard.press("Tab");
  }
  await expect(box).toBeFocused();
  await page.keyboard.type(String(s.payment.height));
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: `Block ${s.payment.height}` })).toBeVisible();
});

test("unknown pages and ids say so", async ({ page }) => {
  await page.goto("/block/99999999");
  await expect(page.getByRole("alert")).toContainText("No such block");
  await page.goto("/tx/zz");
  await expect(page.getByRole("alert")).toContainText("No such transaction");
  await page.goto("/address/lt1nope");
  await expect(page.getByRole("alert")).toContainText("No such address");
  await page.goto("/nowhere");
  await expect(page.getByRole("heading", { level: 1, name: "Page not found" })).toBeVisible();
  await accessible(page);
});

test("screenshots (LTR_E2E_SHOTS=<dir>)", async ({ page }, info) => {
  const dir = process.env.LTR_E2E_SHOTS;
  test.skip(!dir, "set LTR_E2E_SHOTS to a directory to capture every page");
  const pages: [string, string][] = [
    ["overview", "/"],
    ["blocks", "/blocks"],
    ["block", `/block/${s.payment.height}`],
    ["tx", `/tx/${s.payment.txid}`],
    ["address", `/address/${s.recipient}`],
    ["mempool", "/mempool"],
    ["insights", "/insights"],
    ["supply", "/supply"],
    ["mining", "/mining"],
    ["network", "/network"],
    ["outputs", "/outputs"],
  ];
  for (const [name, path] of pages) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await page.screenshot({ path: `${dir}/${info.project.name}-${name}.png`, fullPage: true });
  }
});

test("insights: the hub leads to the supply check, which adds up and matches the node", async ({ page }) => {
  const height = await explorerCaughtUp(s);
  await page.goto("/");
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Insights" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Insights" })).toBeVisible();
  await accessible(page);
  await page.getByRole("region", { name: "Supply check", exact: true }).getByRole("link", { name: "Open the supply check" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Supply check" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Insights" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  // The check's own "At block" (the next-halving ledger has one too).
  await expect(ledger(page.locator(".supply-top"), "At block")).toHaveText(String(height));
  await expect(ledger(page, "Unexplained difference")).toContainText("none");
  // Regtest pays 50 coins a block and the wallet's coinbases claim everything they may.
  await expect(ledger(page, "Issued by the schedule")).toContainText(`${shownCoins(String(height * 50))} LTR`);
  await expect(page.getByRole("region", { name: "Against the node", exact: true })).toContainText("Matches");
  await expect(page.getByRole("region", { name: "Coinbases that claimed less", exact: true })).toContainText(
    "Every coinbase claimed all it could.",
  );
  const api = await (await page.request.get("/api/supply")).json();
  expect(api.check).toEqual({ expected_utxo_value: height * 50 * 1e8, difference: 0, ok: true });
  expect(api.node.compared).toBe(true);
  expect(api.node.utxo_value).toBe(api.index.utxo_value);
  expect(api.node.utxo_count).toBe(api.index.utxo_count);
  // One ceiling, [SUBSIDY-1]'s regtest figure, which already leaves out the genesis block.
  expect(api.schedule.most_ever).toBe(2_099_994_997_690_000);
  expect(api.schedule).not.toHaveProperty("total");
  expect(api.schedule).not.toHaveProperty("genesis_subsidy");
  // The countdown: regtest halves every 210,000 blocks and has no free period; the date is an estimate.
  expect(api.halving.next_halving).toMatchObject({
    height: 210_000,
    blocks_left: 210_000 - height,
    number: 1,
    subsidy_before: 50 * 1e8,
    subsidy_after: 25 * 1e8,
    estimate: true,
  });
  expect(api.halving.next_halving.estimated_time).toBe(
    api.halving.tip_time + (210_000 - height) * api.halving.target_spacing,
  );
  expect(api.halving.launch_period).toBeNull();
  const countdown = page.getByRole("region", { name: "Next halving", exact: true });
  // Heights in a ledger are <Digits>: grouped by spacing, so their text is the plain number.
  await expect(countdown.locator(".ledger-row").filter({ hasText: /^At block/ })).toContainText(String(210_000));
  await expect(countdown.locator(".ledger-row").filter({ hasText: /^Blocks to go/ })).toContainText(String(210_000 - height));
  await expect(countdown.locator(".ledger-row").filter({ hasText: /^Blocks to go/ })).toContainText(`after block ${height}`);
  await expect(countdown.locator(".ledger-row").filter({ hasText: /^Subsidy/ })).toContainText("the 1st halving");
  const day = new Date(api.halving.next_halving.estimated_time * 1000).toISOString().slice(0, 10);
  await expect(countdown.locator(".ledger-row").filter({ hasText: /^Estimated date/ })).toContainText(`${day} estimate`);
  await expect(countdown).toContainText("not on a date");
  // The ceiling is the page's figure, with its rule as the source.
  const ceiling = page.locator(".supply-top .figure");
  await expect(ceiling).toContainText("Most that can ever be issued");
  await expect(ceiling).toContainText("the genesis block, which issues nothing");
  await expect(page.getByRole("region", { name: "The schedule", exact: true })).not.toContainText("All eras");
  // The schedule drawn: its sentence and its table of eras.
  const eras = page.getByRole("region", { name: "Issuance, era by era", exact: true });
  await expect(eras).toContainText(`By block ${formatNumber(height)} the schedule has issued`);
  await eras.getByText("Show the numbers as a table").click();
  await expect(eras.getByRole("table", { name: "The subsidy schedule, era by era" }).getByRole("rowheader")).toHaveCount(33);
  await fitsWidth(page);
  await accessible(page);
});

test("insights: mining and security, with charts, tables and the reorganisation log", async ({ page }) => {
  const height = await explorerCaughtUp(s);
  await page.goto("/mining");
  await expect(page.getByRole("heading", { level: 1, name: "Mining and security" })).toBeVisible();
  await expect(page.locator(".mining-top .figure-value")).toContainText("H/s");
  await expect(ledger(page, "Target interval")).toHaveText("600 s");
  await expect(page.getByText("so it is an estimate")).toBeVisible();
  await expect(page.getByRole("img", { name: "Difficulty by block height" })).toBeVisible();
  await expect(page.getByRole("img", { name: "Blocks by interval" })).toBeVisible();
  await expect(page.getByRole("img", { name: "Estimated hash rate per day of blocks" })).toBeVisible();
  // The numbers behind a chart, without a pointer.
  const difficulty = page.getByRole("region", { name: /^Difficulty, last/ });
  await difficulty.getByText("Show the numbers as a table").click();
  await expect(difficulty.getByRole("rowheader").first()).toHaveText(String(height));
  // The caption promises transactions per block: the table has them.
  await expect(difficulty.getByRole("table", { name: "Difficulty, interval and transactions per block" })).toBeVisible();
  await expect(difficulty.getByRole("columnheader", { name: "Transactions" })).toBeVisible();
  // Another window.
  await page.getByLabel("Blocks to look back over").selectOption("30");
  await expect(page).toHaveURL(/window=30$/);
  await expect(page.getByRole("region", { name: "Difficulty, last 30 blocks", exact: true })).toBeVisible();
  // The log shows what the explorer recorded.
  const reorgs = await (await page.request.get("/api/reorgs?limit=50")).json();
  const log = page.getByRole("region", { name: "Reorganisations seen by this explorer", exact: true });
  await expect(log).toContainText(`${formatNumber(reorgs.recorded)} recorded`);
  const latest = log.getByRole("table", { name: "Reorganisations, newest first" });
  if (reorgs.reorgs.length === 0) {
    await expect(log).toContainText("None so far.");
  } else {
    await expect(latest.getByRole("rowheader")).toHaveCount(reorgs.reorgs.length);
  }
  // The depth histogram: every kept entry counted once, in fixed ranges, chart and table.
  const buckets: { min: number; max: number | null; count: number }[] = reorgs.histogram.buckets;
  expect(buckets.map((b) => [b.min, b.max])).toEqual([
    [1, 1],
    [2, 2],
    [3, 3],
    [4, 6],
    [7, 10],
    [11, 20],
    [21, 50],
    [51, 100],
    [101, null],
  ]);
  expect(buckets.reduce((n, b) => n + b.count, 0)).toBe(reorgs.histogram.entries);
  expect(reorgs.histogram.entries).toBe(Math.min(reorgs.recorded, reorgs.kept));
  if (reorgs.histogram.entries === 0) {
    // Nothing kept: a sentence, not a chart of nine empty bars.
    await expect(log).toContainText("No reorganisations yet, so no depths to count.");
    await expect(log.getByRole("img", { name: "Reorganisations by depth" })).toHaveCount(0);
  } else {
    // The live-reorganisation test above leaves at least one, so a full run always checks the chart.
    await expect(log.getByRole("img", { name: "Reorganisations by depth" })).toBeVisible();
    await log.getByText("Show the numbers as a table").click();
    const byDepth = log.getByRole("table", { name: "Reorganisations by depth" });
    await expect(byDepth.getByRole("rowheader")).toHaveCount(9);
    // Rows by position: on a phone each cell carries its column's label, so names do not start with the range.
    const first = byDepth.locator("tbody tr").first();
    await expect(first.getByRole("rowheader")).toHaveText("1 block");
    await expect(first.getByRole("cell")).toHaveText(formatNumber(buckets[0]?.count ?? 0));
    await expect(byDepth.getByRole("rowheader").last()).toHaveText("101 or more blocks");
  }
  await fitsWidth(page);
  await accessible(page);
});

test("a test network is marked on every page by its name alone, without colours of its own", async ({ page }) => {
  // The e2e chain is regtest: the kit's network tag in the header rail names it, no sentence says anything more
  // about the network, no band runs across the page, and nothing turns purple or takes the key tag's red.
  await explorerCaughtUp(s);
  for (const path of ["/", "/blocks", "/mempool", "/supply", "/mining", "/nowhere"]) {
    await page.goto(path);
    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    await expect(page.getByTestId("network-banner")).toHaveCount(0);
    await expect(page.getByText(/no value|may be reset|development and tests/i)).toHaveCount(0);
    await expect(page.locator("header .net-mark")).toHaveCount(1);
    await expect(page.locator("header .net-mark")).toHaveText("Regtest");
    await expect(page.locator("header .net-mark")).toBeVisible();
  }
  const look = await page.evaluate(() => {
    const tag = document.querySelector<HTMLElement>("header .net-mark");
    // The key tag's red as this scheme resolves it, to compare against.
    const probe = document.createElement("span");
    probe.style.color = "var(--c-red)";
    document.body.append(probe);
    const red = getComputedStyle(probe).color;
    probe.remove();
    const s = tag ? getComputedStyle(tag) : null;
    return {
      red,
      color: s?.color ?? "",
      background: s?.backgroundColor ?? "",
      border: s?.borderTopStyle ?? "",
      band: getComputedStyle(document.body, "::before").content,
      accent: getComputedStyle(document.documentElement).getPropertyValue("--accent").trim(),
    };
  });
  // A small plate: filled and edged, in steel and ink, never red.
  expect(look.background).not.toBe("rgba(0, 0, 0, 0)");
  expect(look.border).toBe("solid");
  expect([look.color, look.background]).not.toContain(look.red);
  // The tag is the only sign: no band across the top of the page.
  expect(look.band).toBe("none");
  expect(["#5b2b8c", "#c6a5f0"]).not.toContain(look.accent);
  // The tag stays when navigating inside the app.
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Blocks" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Blocks" })).toBeVisible();
  await expect(page.locator("header .net-mark")).toHaveText("Regtest");
  await fitsWidth(page);
  await accessible(page);
});

test("insights: outputs by type and signatures per block", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto("/outputs");
  await expect(page.getByRole("heading", { level: 1, name: "Outputs and signatures" })).toBeVisible();
  const api = await (await page.request.get("/api/outputs")).json();
  await expect(page.locator(".outputs-top .figure-value")).toHaveText(String(api.signatures));
  expect(api.signatures).toBeGreaterThanOrEqual(1); // the payment
  const byType = page.getByRole("region", { name: "Outputs by type", exact: true });
  await expect(byType.getByRole("rowheader", { name: "P2PQH (one key)" })).toBeVisible();
  await expect(byType.getByRole("rowheader", { name: "Data carrier" })).toBeVisible();
  // ADR 0016 is active on regtest: versions 0x03 and 0x04 are named, not reserved.
  expect(api.slh_dsa_active).toBe(true);
  await expect(byType.getByRole("rowheader", { name: "P2SLH (one SLH-DSA key)" })).toBeVisible();
  await expect(byType.getByRole("rowheader", { name: "Hybrid (ML-DSA-65 and SLH-DSA keys)" })).toBeVisible();
  await expect(byType).not.toContainText("Reserved version 0x03");
  await expect(byType).toContainText("On this network versions 0x03 and 0x04 are P2SLH and hybrid outputs");
  await expect(page.getByRole("img", { name: "Signatures per block" })).toBeVisible();
  await fitsWidth(page);
  await accessible(page);
});

test("insights: the network page counts the blocks by payout address and says what the node knows of other nodes", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto("/network");
  await expect(page.getByRole("heading", { level: 1, name: "Network", exact: true })).toBeVisible();
  // The page's figures are the API's own.
  const api = await (await page.request.get("/api/network")).json();
  expect(api.miners.blocks).toBeGreaterThanOrEqual(1);
  await expect(ledger(page, "Blocks counted")).toHaveText(String(api.miners.blocks));
  await expect(ledger(page, "Payout addresses")).toHaveText(String(api.miners.addresses));
  await expect(page.getByText("A payout address is not always one operator")).toBeVisible();
  // What the node knows of other nodes: the counts with their limits said, or the sentence that there are none to show.
  const nodes = page.getByRole("region", { name: "What this explorer’s node knows of other nodes", exact: true });
  await expect(nodes).toContainText("They are not verified, and some may be out of date.");
  await expect(nodes).toContainText("This is a lower bound on the nodes that can be reached, not a census.");
  if (api.nodes.available) await expect(nodes.getByRole("rowheader", { name: "All", exact: true })).toBeVisible();
  else await expect(nodes).toContainText("This explorer has no address counts to show.");
  await fitsWidth(page);
  await accessible(page);
});

test("a block and a transaction show the work behind their confirmations", async ({ page }) => {
  await explorerCaughtUp(s);
  await page.goto(`/block/${s.payment.height}`);
  const work = page.locator(".ledger-row").filter({ has: page.locator("dt", { hasText: /^Work behind it$/ }) });
  await expect(work).toContainText("hashes");
  await expect(work.getByRole("link", { name: "How confirmations work" })).toHaveAttribute("href", "/mining");
  await page.goto(`/tx/${s.payment.txid}`);
  await expect(page.locator(".ledger-row").filter({ has: page.locator("dt", { hasText: /^Work behind it$/ }) })).toContainText(
    "hashes",
  );
  await accessible(page);
});

/** Coins as the CSV writes them: a plain decimal with 8 fraction digits. */
function csvCoins(coins: string): string {
  const [whole = "0", frac = ""] = coins.split(".");
  return `${whole}.${frac.padEnd(8, "0").slice(0, 8)}`;
}

test("an address shows a QR code of itself, black on white in both schemes, and passes axe", async ({ page, isMobile }) => {
  await explorerCaughtUp(s);
  await page.goto(`/address/${s.recipient}`);
  const qr = page.getByRole("img", { name: "QR code of this address" });
  await expect(qr).toBeVisible();
  await expect(qr.locator("rect")).toHaveAttribute("fill", "#fff");
  await expect(qr.locator("path")).toHaveAttribute("fill", "#000");
  // Modest: no bigger than a few centimetres, on a phone smaller still, and never wider than the screen.
  const box = await qr.boundingBox();
  expect(box?.width).toBeLessThanOrEqual(isMobile ? 140 : 164);
  expect(box?.width).toBeGreaterThanOrEqual(120);
  const address = page.locator(".address-full");
  const at = await address.boundingBox();
  if (isMobile && box && at) expect(box.y).toBeGreaterThanOrEqual(at.y + at.height - 1); // below the address on a phone
  await fitsWidth(page);
  await accessible(page);
});

test("Download CSV saves the address's history: header, ISO time, 8-digit amounts, newest first", async ({ page, isMobile }) => {
  await explorerCaughtUp(s);
  await page.goto(`/address/${s.recipient}`);
  const button = page.getByRole("button", { name: "Download CSV" });
  await expect(button).toBeVisible();
  if (isMobile) expect((await button.boundingBox())?.height).toBeGreaterThanOrEqual(44);
  await accessible(page);
  const api = await (await page.request.get(`/api/address/${s.recipient}`)).json();

  const [download] = await Promise.all([page.waitForEvent("download"), button.click()]);
  expect(download.suggestedFilename()).toBe(`lataris-${s.recipient}.csv`);
  const text = readFileSync(await download.path(), "utf8");
  // CRLF line endings, a header, then one line per confirmed transaction.
  expect(text.endsWith("\r\n")).toBe(true);
  expect(text.replaceAll("\r\n", "")).not.toContain("\n");
  const lines = text.split("\r\n").slice(0, -1);
  expect(lines[0]).toBe("txid,block_height,time_utc,received,sent,net");
  expect(lines.length - 1).toBe(api.tx_count);
  const fields = lines.slice(1).map((l) => l.split(","));
  for (const f of fields) {
    expect(f).toHaveLength(6);
    expect(f[2]).toMatch(/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
    for (const amount of f.slice(3)) expect(amount).toMatch(/^-?\d+\.\d{8}$/);
  }
  // The test payment: its block, and its amount received, nothing sent.
  const paid = fields.filter((f) => f[0] === s.payment.txid);
  expect(paid).toHaveLength(1);
  const amount = csvCoins(s.payment.amount);
  expect(paid[0]?.[1]).toBe(String(s.payment.height));
  expect(paid[0]?.slice(3)).toEqual([amount, "0.00000000", amount]);
  // Newest first.
  const heights = fields.map((f) => Number(f[1]));
  expect(heights).toEqual([...heights].sort((a, b) => b - a));
  // Said once it has ended.
  await expect(page.getByRole("status").filter({ hasText: /^Downloaded \d+ transactions?\.$/ })).toBeVisible();
  await expect(page.getByRole("button", { name: "Download CSV" })).toBeVisible();
  await accessible(page);
});

// The service worker answers the page's requests itself, where a test cannot hold them back: blocked here.
test.describe("a download in progress", () => {
  test.use({ serviceWorkers: "block" });

  test("Download CSV shows its progress, can be cancelled, and then downloads nothing", async ({ page }) => {
    await explorerCaughtUp(s);
    // The miner's address holds a coinbase per block: several pages. The later ones are held back until the test lets go,
    // so the run is still going when it looks at it.
    let release = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    await page.route(/\/api\/address\/[^?]+\?older=/, async (route) => {
      await gate;
      await route.continue().catch(() => {});
    });
    await page.goto(`/address/${s.miner}`);
    let saved = false;
    page.on("download", () => {
      saved = true;
    });
    await page.getByRole("button", { name: "Download CSV" }).click();
    const cancel = page.getByRole("button", { name: "Cancel" });
    await expect(cancel).toBeVisible();
    await expect(page.getByText(/^\d+ of \d+ transactions collected\.$/)).toBeVisible();
    await accessible(page);
    await cancel.click();
    release();
    await expect(page.getByRole("status").filter({ hasText: "Cancelled. Nothing was downloaded." })).toBeVisible();
    await expect(page.getByRole("button", { name: "Download CSV" })).toBeVisible();
    await page.waitForTimeout(500);
    expect(saved).toBe(false);
    await accessible(page);
  });
});

test("API page: every route, the wallet service's errors and limits, and the DB-IP credit", async ({ page }) => {
  await page.goto("/");
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "API" }).click();
  await expect(page).toHaveURL(/\/api-docs$/);
  await expect(page.getByRole("heading", { level: 1, name: "API" })).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "API" })).toHaveAttribute("aria-current", "page");
  await expect(page).toHaveTitle("API · Lataris Explorer");
  // Every route has its heading, its description and an example answer.
  for (const e of ALL_ENDPOINTS) {
    const route = page.getByRole("heading", { level: 3, name: `${e.method} ${e.path}`, exact: true });
    await expect(route, e.id).toBeVisible();
    const entry = page.locator("article.api-endpoint").filter({ has: route });
    await expect(entry.locator(".api-summary"), e.id).toHaveText(e.summary);
    await expect(entry.locator("figure pre"), e.id).toContainText(e.answer.split("\n")[0] ?? "");
    for (const f of [...(e.query ?? []), ...(e.body ?? [])]) {
      await expect(entry.getByRole("rowheader", { name: f.name, exact: true }), `${e.id} ${f.name}`).toBeVisible();
    }
  }
  expect(ALL_ENDPOINTS.length).toBe(22);
  // The general rules.
  const general = page.getByRole("region", { name: "General", exact: true });
  for (const g of GENERAL) await expect(general.getByRole("rowheader", { name: g.name, exact: true })).toBeVisible();
  await expect(general).toContainText("20 requests a second");
  // The wallet service: errors and limits.
  const wallet = page.getByRole("region", { name: "Wallet service", exact: true });
  for (const e of WALLET_ERRORS) await expect(wallet.getByRole("rowheader", { name: e.name, exact: true }), e.name).toBeVisible();
  for (const l of WALLET_LIMITS) await expect(wallet.getByRole("rowheader", { name: l.name, exact: true }), l.name).toBeVisible();
  await expect(wallet).toContainText("Cache-Control: no-store");
  await expect(wallet).toContainText("never in a URL");
  // The credit the licence asks for.
  const credit = page.getByRole("link", { name: REGION_CREDIT.text, exact: true });
  await expect(credit).toHaveAttribute("href", "https://db-ip.com");
  await expect(credit).toHaveAttribute("rel", /noopener/);
  await expect(page.getByRole("link", { name: REGION_CREDIT.licence, exact: true })).toHaveAttribute(
    "href",
    "https://creativecommons.org/licenses/by/4.0/",
  );
  await expect(page.getByText(API_TEXT.shortened)).toBeVisible();
  await fitsWidth(page);
  await accessible(page);
});

test("the documented routes answer as the API page says", async ({ page }) => {
  // The page's own claims, against the running explorer: the plain routes answer JSON, an unknown search is a
  // JSON error, and the region hint has the documented shape.
  await explorerCaughtUp(s);
  for (const path of ["/api/summary", "/api/blocks?limit=2", "/api/mempool", "/api/supply", "/api/mining?window=30", "/api/network?window=30", "/api/reorgs?limit=5", "/api/outputs", "/api/health"]) {
    const r = await page.request.get(path);
    expect(r.status(), path).toBe(200);
    expect(r.headers()["content-type"], path).toContain("application/json");
  }
  const miss = await page.request.get("/api/search?q=not-a-thing");
  expect(miss.status()).toBe(404);
  expect(typeof (await miss.json()).error).toBe("string");
  const region = await page.request.get("/api/region");
  expect(region.status()).toBe(200);
  expect(Object.keys(await region.json())).toEqual(["language"]);
  const tip = await page.request.get("/api/wallet/v1/tip");
  expect(tip.headers()["cache-control"]).toBe("no-store");
  expect(Object.keys(await tip.json()).sort()).toEqual(["caught_up", "genesis", "hash", "height", "network"]);
  const bad = await page.request.post("/api/wallet/v1/history", { data: { keys: "x" } });
  expect(bad.status()).toBe(400);
  expect((await bad.json()).code).toBe("bad_request");
});
