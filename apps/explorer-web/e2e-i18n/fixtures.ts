// A small chain, as the explorer's API would answer for it (apps/explorer-web/src/api.ts has the shapes).
import type { Page } from "@playwright/test";

const h = (c: string) => c.repeat(64);
export const TIP = 1250;
export const HASH = h("a");
export const TXID = h("9");
export const ADDRESS = "tlt1p35whm2hymh3z099rjy864adhrz3hafujtzydnucednl9p4pnaldsshnjmu";
const NOW = Math.floor(Date.now() / 1000);

const blocks = Array.from({ length: 20 }, (_, i) => ({
  height: TIP - i,
  hash: h((i % 9 + 1).toString(16)),
  time: NOW - 60 * (i + 1),
  tx_count: 1 + (i % 3),
  size: 800 + i * 30,
  weight: 3200 + i * 100,
  fees: 4560,
  reward: 5000004560,
}));

const work = { hashes: "16777216", blocks: 1, at_current_rate: { seconds: 14, hours: "0.004", window: 120 }, estimate: true };
const mined = Array.from({ length: 30 }, (_, i) => ({ height: TIP - 29 + i, time: NOW - 60 * (30 - i), interval: 58 + (i % 5), difficulty: "1.250", tx_count: 1 + (i % 4), sigs: i % 6 }));

export const API: Record<string, unknown> = {
  summary: {
    network: "devnet",
    synced: true,
    tip: { height: TIP, hash: HASH, time: NOW - 60 },
    difficulty: "1.250",
    hashrate: 4210000,
    supply: 6250000000000,
    mempool: { count: 3, vsize: 1520, fees: 4560 },
    blocks: blocks.slice(0, 10),
    trust: { operator: null, notice: "", rejected: null },
  },
  blocks: { blocks, next: TIP - 20 },
  block: {
    hash: HASH, height: TIP, confirmations: 3, version: 1, previousblockhash: h("b"), nextblockhash: null, merkleroot: h("c"), witnessroot: h("d"),
    time: NOW - 60, bits: "1d00ffff", nonce: 123456, difficulty: "1.250", size: 812, weight: 3248, tx_count: 2, fees: 4560, reward: 5000004560, unclaimed: 1000, sigs: 2,
    work_behind: work,
    txs: [
      { txid: TXID, fee: null, value_out: 5000000000, inputs: 1, outputs: 1, coinbase: true },
      { txid: h("8"), fee: 2840, value_out: 150000000, inputs: 1, outputs: 2, coinbase: false },
    ],
    page: 0, pages: 1,
  },
  tx: {
    txid: TXID, wtxid: h("7"), version: 1, locktime: 0, size: 5321, vsize: 1420, weight: 5680, coinbase: false, fee: 2840, fee_rate: 2000, value_out: 150000000,
    status: { confirmed: true, block_hash: HASH, block_height: TIP, block_time: NOW - 60, confirmations: 3, work_behind: work },
    vin: [{ n: 0, txid: h("6"), vout: 1, value: 150002840, lock: { version: 1, type: "p2pqh", program: h("5"), address: ADDRESS } }],
    vout: [
      { n: 0, value: 150000000, lock: { version: 1, type: "p2pqh", program: h("5"), address: ADDRESS }, spent_by: { txid: h("4"), vin: 0, confirmed: true } },
      { n: 1, value: 0, lock: { version: 0, type: "data", program: "48656c6c6f" } },
    ],
  },
  address: {
    address: ADDRESS, type: "p2pqh", balance: 150000000, received: 250000000, sent: 100000000, tx_count: 2, utxo_count: 1,
    txs: [{ txid: TXID, height: TIP, time: NOW - 60, received: 150000000, sent: 0 }],
    pages: 1, older: null, newer: null, pending_count: 1, pending: [{ txid: h("3"), time: NOW - 20, received: 1000, sent: 0 }],
    utxos: [{ txid: TXID, vout: 0, value: 150000000, height: TIP, coinbase: false }],
  },
  mempool: {
    count: 3, vsize: 1520, fees: 4560,
    histogram: [{ min_fee_rate: 1, count: 3, vsize: 1520 }],
    txs: [{ txid: h("2"), fee: 2840, vsize: 1420, fee_rate: 2000, time: NOW - 30 }],
  },
  supply: {
    height: TIP, hash: HASH,
    schedule: { issued: 6250000000000, next_subsidy: 5000000000, initial_subsidy: 5000000000, halving_interval: 210000, launch_free_blocks: 0, most_ever: 2099999997690000 },
    index: { claimed: 6250000000000, fees: 4560, unclaimed: 1000, unclaimed_blocks: 1, data_carrier_value: 0, utxo_value: 6249999999000, utxo_count: 1300 },
    check: { expected_utxo_value: 6249999999000, difference: 0, ok: true },
    unclaimed: [{ height: TIP, unclaimed: 1000 }],
    halving: { tip_height: TIP, tip_time: NOW - 60, target_spacing: 60, next_halving: { height: 210000, blocks_left: 208750, number: 1, subsidy_before: 5000000000, subsidy_after: 2500000000, estimated_time: NOW + 12525000, estimate: true }, launch_period: null },
    node: { compared: true, height: TIP, hash: HASH, utxo_value: 6249999999000, utxo_count: 1300, fetched_at: NOW - 100, difference: 0, count_difference: 0 },
  },
  mining: {
    tip: { height: TIP, hash: HASH, time: NOW - 60 }, target_spacing: 60, requested: 120, window: 30,
    hashrate: { blocks: 30, work: "503316480", seconds: 1740, hashes_per_second: "289262.345", estimate: true },
    difficulty: "1.250", chain_work: "4294967296000", recent: mined,
    intervals: { count: 29, mean: 59.8, median: 60, min: 2, max: 140, buckets: [{ label: "0 to 0.5 target", min: null, max: 30, count: 3 }, { label: "0.5 to 1.5 target", min: 31, max: 90, count: 24 }, { label: "over 1.5 target", min: 91, max: null, count: 2 }] },
    history: { bucket_blocks: 1440, days: 1, buckets: [{ index: 0, from_height: 1, to_height: 1250, blocks: 1250, first_time: NOW - 80000, last_time: NOW - 60, seconds: 79940, work: "20971520000", hashes_per_second: "262.350", difficulty: "1.250", txs: 1400, sigs: 60 }] },
  },
  network: {
    tip: { height: TIP, hash: HASH, time: NOW - 60 }, requested: 120, window: 120,
    miners: {
      from_height: TIP - 119, to_height: TIP, blocks: 120, unattributed: 0, addresses: 3, largest_share: "0.600", half_count: 1,
      top: [
        { address: ADDRESS, type: "p2pqh", version: 1, program: h("5"), blocks: 72, share: "0.600" },
        { address: null, type: "reserved", version: 9, program: h("6"), blocks: 30, share: "0.250" },
        { address: ADDRESS.replace("tlt1p35", "tlt1p36"), type: "p2pqh", version: 1, program: h("7"), blocks: 18, share: "0.150" },
      ],
    },
    history: {
      bucket_blocks: 1440, days: 1,
      buckets: [{ index: 0, from_height: 1, to_height: TIP, first_time: NOW - 80000, last_time: NOW - 60, blocks: TIP, unattributed: 0, addresses: 3, largest_share: "0.512", half_count: 2 }],
    },
    reorgs: { recorded: 1, kept: 1, deepest_listed: 2, max_reorg: 100, reorgs: [{ seq: 1, time: NOW - 5000, fork_height: 1248, depth: 2, blocks: [{ height: 1249, hash: h("e"), time: NOW - 5100 }] }], histogram: { entries: 1, buckets: [{ min: 1, max: 1, count: 0 }, { min: 2, max: 2, count: 1 }, { min: 3, max: null, count: 0 }] } },
    nodes: { available: true, known: 212, tried: 9, networks: { ipv4: { known: 180, tried: 8 }, ipv6: { known: 20, tried: 1 }, onion: { known: 12, tried: 0 }, i2p: { known: 0, tried: 0 } }, fetched_at: NOW - 30 },
  },
  reorgs: { recorded: 1, kept: 1, deepest_listed: 2, max_reorg: 100, reorgs: [{ seq: 1, time: NOW - 5000, fork_height: 1248, depth: 2, blocks: [{ height: 1249, hash: h("e"), time: NOW - 5100 }] }], histogram: { entries: 1, buckets: [{ min: 1, max: 1, count: 0 }, { min: 2, max: 2, count: 1 }, { min: 3, max: null, count: 0 }] } },
  outputs: {
    height: TIP, slh_dsa_active: false,
    classes: [{ version: 1, type: "p2pqh", created: { count: 1300, value: 6250000000000 }, unspent: { count: 1200, value: 6100000000000 }, spent: { count: 100, value: 150000000000 } }, { version: 0, type: "data", created: { count: 1, value: 0 }, unspent: { count: 1, value: 0 }, spent: { count: 0, value: 0 } }],
    total: { created: { count: 1301, value: 6250000000000 }, unspent: { count: 1201, value: 6100000000000 } }, txs: 1300, inputs: 60, signatures: 60,
  },
};

/** Answer every /api call of the app from the fixtures. */
export async function mockApi(page: Page): Promise<void> {
  await page.route("**/api/**", async (route) => {
    const url = new URL(route.request().url());
    const p = url.pathname;
    const json = (body: unknown, status = 200) => route.fulfill({ status, contentType: "application/json", body: JSON.stringify(body) });
    if (p === "/api/events") return route.abort();
    if (p === "/api/summary") return json(API.summary);
    if (p === "/api/blocks") return json(API.blocks);
    if (p.startsWith("/api/block/")) return json(API.block);
    if (p.startsWith("/api/tx/")) return json(API.tx);
    if (p.startsWith("/api/address/")) return json(API.address);
    if (p === "/api/mempool") return json(API.mempool);
    if (p === "/api/supply") return json(API.supply);
    if (p === "/api/mining") return json(API.mining);
    if (p === "/api/network") return json(API.network);
    if (p === "/api/reorgs") return json(API.reorgs);
    if (p === "/api/outputs") return json(API.outputs);
    if (p === "/api/search") return json({ error: "Nothing matches that." }, 404);
    return json({ error: "not found" }, 404);
  });
}
