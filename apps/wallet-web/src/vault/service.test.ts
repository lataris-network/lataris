import { describe, expect, it } from "vitest";
import { type Fetch, ServiceError, WalletService } from "./service";

function fake(answers: (Response | Error)[], seen: { url: string; init?: RequestInit }[] = []): Fetch {
  return async (url, init) => {
    seen.push({ url, ...(init ? { init } : {}) });
    const a = answers.shift();
    if (!a) throw new Error("no more answers");
    if (a instanceof Error) throw a;
    return a;
  };
}

const json = (v: unknown, status = 200, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(v), { status, headers: { "content-type": "application/json", ...headers } });

describe("the wallet service client", () => {
  it("sends keys in the body, never in the URL, without cookies", async () => {
    const seen: { url: string; init?: RequestInit }[] = [];
    const s = new WalletService(fake([json({ ok: true })], seen));
    await s.history({ keys: ["ab".repeat(32)] });
    expect(seen[0]?.url).toBe("/api/wallet/v1/history");
    expect(seen[0]?.init?.method).toBe("POST");
    expect(seen[0]?.init?.credentials).toBe("omit");
    expect(String(seen[0]?.init?.body)).toContain("ab".repeat(32));
  });

  it("says how long to wait when the service is busy or the budget is spent", async () => {
    const s = new WalletService(fake([json({ error: "x", code: "key_budget" }, 429, { "retry-after": "17" })]));
    const e = await s.tip().catch((x: unknown) => x);
    expect(e).toBeInstanceOf(ServiceError);
    expect((e as ServiceError).code).toBe("key_budget");
    expect((e as ServiceError).retryAfter).toBe(17);
    const off = await new WalletService(fake([new TypeError("down")])).tip().catch((x: unknown) => x);
    expect((off as ServiceError).code).toBe("offline");
  });

  it("asks again for transactions a truncated answer left out", async () => {
    const t = (n: number) => n.toString(16).padStart(64, "0");
    const seen: { url: string; init?: RequestInit }[] = [];
    const s = new WalletService(
      fake(
        [
          json({ txs: [{ txid: t(1), status: "mempool", hex: "00" }], truncated: true }),
          json({ txs: [{ txid: t(2), status: "unknown" }], truncated: false }),
        ],
        seen,
      ),
    );
    const got = await s.txs([t(1), t(2), t(1)]);
    expect(got.map((x) => x.txid)).toEqual([t(1), t(2)]);
    expect(JSON.parse(String(seen[1]?.init?.body))).toEqual({ txids: [t(2)] });
  });

  it("stops between two answers when the round is over, and gives what came", async () => {
    const seen: { url: string; init?: RequestInit }[] = [];
    const t = (n: number) => String(n).repeat(64);
    const one = (n: number) => json({ txs: [{ txid: t(n), status: "unknown" }], truncated: true });
    const s = new WalletService(fake([one(1), one(2), one(3)], seen));
    const got = await s.txs([t(1), t(2), t(3)], () => seen.length === 2);
    expect(got.map((x) => x.txid)).toEqual([t(1), t(2)]);
    expect(seen).toHaveLength(2);
  });

  it("asks an absolute URL in a browser, where the worker runs from a Blob URL", async () => {
    const g = globalThis as { location?: unknown };
    const before = g.location;
    g.location = { origin: "https://wallet.example" };
    try {
      const seen: { url: string; init?: RequestInit }[] = [];
      await new WalletService(fake([json({})], seen)).tip();
      expect(seen[0]?.url).toBe("https://wallet.example/api/wallet/v1/tip");
    } finally {
      g.location = before;
    }
  });

  it("gives up on a request the service never answers", async () => {
    // Review C, L3: a hostile service must not hold a restore (and the unlocked wallet) open forever.
    const hang: Fetch = (_url, init) =>
      new Promise((_resolve, reject) => {
        init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
      });
    const s = new WalletService(hang, "/api/wallet/v1", 0, 50);
    const e = await s.tip().catch((x: unknown) => x);
    expect(e).toBeInstanceOf(ServiceError);
    expect((e as ServiceError).code).toBe("offline");
  });

  it("waits out a short rate limit and asks again, and paces its requests", async () => {
    const seen: { url: string; init?: RequestInit }[] = [];
    const s = new WalletService(
      fake([json({ error: "x", code: "rate_limited" }, 429, { "retry-after": "1" }), json({ ok: 1 })], seen),
      "/api/wallet/v1",
      50,
    );
    const t0 = Date.now();
    expect(await s.tip()).toEqual({ ok: 1 });
    expect(seen).toHaveLength(2);
    expect(Date.now() - t0).toBeGreaterThanOrEqual(1000);
    // A key budget refusal (a long wait) is not retried here: the caller decides.
    const b = new WalletService(fake([json({ code: "key_budget" }, 429, { "retry-after": "300" })]), "/api/wallet/v1", 0);
    expect(((await b.tip().catch((e: unknown) => e)) as ServiceError).code).toBe("key_budget");
  });
});
