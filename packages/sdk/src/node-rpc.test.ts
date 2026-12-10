import { describe, expect, it } from "vitest";
import { confirmationMeter, CONFIRMATION_CAVEAT } from "./confirm.js";
import { LtrError, ResponseError } from "./errors.js";
import { NodeClient } from "./node-rpc.js";
import { mockFetch, rpcResult, WAL8 } from "./test-util.js";

const H = "ab".repeat(32);

function node(answers: Record<string, unknown>) {
  const m = mockFetch((req) => rpcResult(req, answers[(req.body as { method: string }).method] ?? null));
  return { c: new NodeClient({ url: "http://127.0.0.1:47532/", fetch: m.fetch }), calls: m.calls };
}

describe("NodeClient", () => {
  it("reads chain info, with positional parameters", async () => {
    const { c, calls } = node({
      getblockchaininfo: { chain: "regtest", blocks: 5, headers: 5, bestblockhash: H, time: 10, mediantime: 9, pruned: false },
      getblockhash: H,
      getblockcount: 5,
    });
    const info = await c.getBlockchainInfo();
    expect([info.chain, info.blocks, info.bestBlockHash, info.pruned, info.pruneHeight]).toEqual(["regtest", 5, H, false, null]);
    expect(await c.getBlockHash(3)).toBe(H);
    expect((calls[1]?.body as { params: unknown }).params).toEqual([3]);
    expect(await c.getBlockCount()).toBe(5);
    await expect(c.getBlockHash(-1)).rejects.toBeInstanceOf(LtrError);
  });

  it("reads outputs and fees exactly", async () => {
    const { c } = node({
      gettxout: { confirmations: 2, value: "50.00000000", value_units: 5_000_000_000, coinbase: true, lock: { type: "p2pqh", address: WAL8.addresses.A } },
      getmempoolinfo: { size: 1, bytes: 4_000, total_fee_units: 1_234, maxmempool: 1, minrelayfeerate: 1 },
      estimatesmartfee: { feerate: 3, unit: "units/vB", blocks: 6, source: "mempool" },
    });
    const out = await c.getTxOut(H, 0);
    expect([out?.value, out?.address, out?.coinbase]).toEqual([5_000_000_000n, WAL8.addresses.A, true]);
    expect((await c.getMempoolInfo()).totalFee).toBe(1_234n);
    expect(await c.estimateSmartFee(6)).toEqual({ feeRate: 3, blocks: 6, source: "mempool" });
    await expect(c.estimateSmartFee(0)).rejects.toBeInstanceOf(LtrError);
    expect(await node({}).c.getTxOut(H, 0)).toBeNull();
  });

  it("checks hashes and hex before sending, and answers after", async () => {
    const { c, calls } = node({ sendrawtransaction: H, getbestblockhash: "nothex" });
    expect(await c.sendRawTransaction("00FF")).toBe(H);
    expect((calls[0]?.body as { params: unknown }).params).toEqual(["00ff"]);
    await expect(c.sendRawTransaction("0")).rejects.toBeInstanceOf(LtrError);
    await expect(c.getBlock("xyz")).rejects.toBeInstanceOf(LtrError);
    await expect(c.getBestBlockHash()).rejects.toBeInstanceOf(ResponseError);
  });

  it("validates addresses, agreeing with the local parser", async () => {
    const ok = node({ validateaddress: { isvalid: true, address: WAL8.addresses.A, network: "regtest", lock: { type: "p2pqh" } } });
    expect(await ok.c.validateAddress(WAL8.addresses.A)).toEqual({ valid: true, address: WAL8.addresses.A, network: "regtest", type: "p2pqh" });
    const no = node({ validateaddress: { isvalid: false, error: "bad checksum" } });
    expect(await no.c.validateAddress("x")).toEqual({ valid: false, error: "bad checksum" });
  });
});

describe("confirmation meter (ADR 0011): times, not block counts, and never final", () => {
  it("needs 1, 10 and 60 confirmations on main's one-minute blocks", () => {
    const m = confirmationMeter("main", 0);
    expect([m.stage, m.small, m.everyday, m.large]).toEqual(["seen", 1, 10, 60]);
    expect(m.summary).toBe("Not yet in a block. Safe for small payments after 1 confirmation (about a minute).");
    expect(confirmationMeter("main", 1).summary).toBe("Safe for small payments. Everyday amounts after 9 confirmations more, about 9 minutes.");
    expect(confirmationMeter("main", 60).stage).toBe("large");
  });

  it("scales to each network's block time", () => {
    const d = confirmationMeter("devnet", 0);
    expect([d.small, d.everyday, d.large]).toEqual([2, 20, 120]);
    const r = confirmationMeter("regtest", 1);
    expect([r.stage, r.small, r.everyday, r.large]).toEqual(["everyday", 1, 1, 6]);
  });

  it("never calls a payment final", () => {
    for (const n of [0, 1, 10, 60, 1_000]) {
      expect(confirmationMeter("main", n).summary.toLowerCase()).not.toMatch(/\bfinal\b|irreversible|guarantee/);
    }
    // The caveat promises no finality: each confirmation only makes a payment harder to reverse.
    expect(CONFIRMATION_CAVEAT).toMatch(/harder to reverse/);
    expect(CONFIRMATION_CAVEAT).not.toMatch(/\bfinal\b|irreversible|guarantee/i);
  });
});
