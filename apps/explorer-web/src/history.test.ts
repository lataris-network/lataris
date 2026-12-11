import { describe, expect, it } from "vitest";
import { ApiError, type HistoryCursor } from "./api";
import type { HistoryRow } from "./csv";
import { Cancelled, collectHistory, type HistoryPage } from "./history";

const tx = (n: number): HistoryRow => ({
  txid: n.toString(16).padStart(64, "0"),
  height: 1000 - n,
  time: 1_700_000_000 + n,
  received: 100,
  sent: 0,
});

/** A history of `total` transactions served 25 to a page, newest first, by the API's cursors. */
function server(total: number, page = 25) {
  const calls: HistoryCursor[] = [];
  const fetchPage = async (at: HistoryCursor): Promise<HistoryPage> => {
    calls.push(at);
    const start = at !== null && "older" in at ? Number(at.older) : 0;
    const txs = Array.from({ length: Math.min(page, total - start) }, (_, i) => tx(start + i));
    const next = start + txs.length;
    return { txs, older: next < total ? String(next) : null };
  };
  return { fetchPage, calls };
}

const fast = { gapMs: 0, retryMs: 0 };

describe("collectHistory", () => {
  it("follows the older cursor to the end, newest first", async () => {
    const s = server(60);
    const got = await collectHistory(s.fetchPage, fast);
    expect(got.capped).toBe(false);
    expect(got.rows).toHaveLength(60);
    expect(got.rows.map((r) => r.height)).toEqual(Array.from({ length: 60 }, (_, i) => 1000 - i));
    expect(s.calls).toEqual([null, { older: "25" }, { older: "50" }]);
  });
  it("reports progress after every page", async () => {
    const seen: number[] = [];
    await collectHistory(server(60).fetchPage, { ...fast, onProgress: (n) => seen.push(n) });
    expect(seen).toEqual([25, 50, 60]);
  });
  it("stops at the limit and says it was capped", async () => {
    const s = server(100);
    const got = await collectHistory(s.fetchPage, { ...fast, limit: 40 });
    expect(got.rows).toHaveLength(40);
    expect(got.capped).toBe(true);
    expect(got.rows[39]?.height).toBe(1000 - 39);
    expect(s.calls).toHaveLength(2);
  });
  it("is not capped when the history is exactly the limit", async () => {
    const got = await collectHistory(server(50).fetchPage, { ...fast, limit: 50 });
    expect(got.rows).toHaveLength(50);
    expect(got.capped).toBe(false);
  });
  it("has no rows for an address with no history", async () => {
    const got = await collectHistory(server(0).fetchPage, fast);
    expect(got).toEqual({ rows: [], capped: false });
  });
  it("lists a transaction once", async () => {
    const fetchPage = async (at: HistoryCursor): Promise<HistoryPage> =>
      at === null ? { txs: [tx(1), tx(2)], older: "2" } : { txs: [tx(2), tx(3)], older: null };
    const got = await collectHistory(fetchPage, fast);
    expect(got.rows.map((r) => r.height)).toEqual([999, 998, 997]);
  });
  it("asks again after too many requests, and gives up on other errors", async () => {
    let n = 0;
    const flaky = async (): Promise<HistoryPage> => {
      n += 1;
      if (n < 3) throw new ApiError(429, "slow down");
      return { txs: [tx(1)], older: null };
    };
    expect((await collectHistory(flaky, fast)).rows).toHaveLength(1);
    expect(n).toBe(3);
    const broken = async (): Promise<HistoryPage> => {
      throw new ApiError(404, "no such address");
    };
    await expect(collectHistory(broken, fast)).rejects.toThrow("no such address");
  });
  it("gives up when it is still told to wait after five tries", async () => {
    let n = 0;
    const busy = async (): Promise<HistoryPage> => {
      n += 1;
      throw new ApiError(503, "busy");
    };
    await expect(collectHistory(busy, fast)).rejects.toBeInstanceOf(ApiError);
    expect(n).toBe(5);
  });
  it("stops when cancelled, between pages and before the first", async () => {
    const c = new AbortController();
    const s = server(100);
    await expect(
      collectHistory(s.fetchPage, { ...fast, signal: c.signal, onProgress: () => c.abort() }),
    ).rejects.toBeInstanceOf(Cancelled);
    expect(s.calls).toHaveLength(1);
    await expect(collectHistory(s.fetchPage, { ...fast, signal: c.signal })).rejects.toBeInstanceOf(Cancelled);
    expect(s.calls).toHaveLength(1);
  });
});
