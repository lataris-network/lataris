import { describe, expect, it } from "vitest";
import {
  AddressError,
  AmountError,
  LtrError,
  PaymentUriError,
  RequestIdUnsupportedError,
  ResponseError,
  TextError,
  WalletLockedError,
} from "./errors.js";
import { invoiceStatusText, isSettled, readInvoice } from "./invoice.js";
import type { RpcParams, RpcTransport } from "./rpc.js";
import { invoiceJson, json, mockFetch, rpcFailure, rpcResult, WAL8 } from "./test-util.js";
import { invoiceParams, SEND_TIMEOUT_MS, WalletClient } from "./wallet.js";

const A = WAL8.addresses.A;

/** A transport answering from a table, recording calls. */
function fake(answers: Record<string, unknown>): RpcTransport & { calls: [string, RpcParams | undefined][] } {
  const calls: [string, RpcParams | undefined][] = [];
  return {
    calls,
    call(method, params) {
      calls.push([method, params]);
      if (!(method in answers)) return Promise.reject(new Error(`unexpected ${method}`));
      const a = answers[method];
      return a instanceof Error ? Promise.reject(a) : Promise.resolve(a);
    },
  };
}

const balances = {
  confirmed: "1.00000000",
  confirmed_units: 100_000_000,
  unconfirmed: "0.50000000",
  unconfirmed_units: 50_000_000,
  immature: "0.00000000",
  immature_units: 0,
  total: "1.50000000",
  total_units: 150_000_000,
};

describe("WalletClient", () => {
  it("reads wallet info and balances as exact units", async () => {
    const t = fake({
      getwalletinfo: {
        loaded: true,
        network: "regtest",
        kind: "hd",
        locked: true,
        unlocked_for: null,
        synced_height: 12,
        birth_height: 0,
        txcount: 3,
        gap_exceeded: false,
        node_height: 12,
        sync_error: null,
        balances,
      },
      getbalances: balances,
    });
    const w = new WalletClient(t);
    const info = await w.getWalletInfo();
    expect(info.loaded && info.balances.total).toBe(150_000_000n);
    expect(w.network).toBe("regtest");
    expect(await w.getBalances()).toEqual({
      confirmed: 100_000_000n,
      unconfirmed: 50_000_000n,
      immature: 0n,
      total: 150_000_000n,
    });
  });

  it("says whether the node stands at the network's tip, and that it is not known where the service does not say", async () => {
    const answer = {
      loaded: true,
      network: "regtest",
      kind: "hd",
      locked: true,
      birth_height: 0,
      txcount: 0,
      gap_exceeded: false,
      balances,
    };
    const tip = async (more: object) => {
      const info = await new WalletClient(fake({ getwalletinfo: { ...answer, ...more } })).getWalletInfo();
      return info.loaded ? info.atNetworkTip : undefined;
    };
    expect(await tip({ at_network_tip: true })).toBe(true);
    expect(await tip({ at_network_tip: false })).toBe(false);
    expect(await tip({ at_network_tip: null })).toBe(null);
    expect(await tip({})).toBe(null);
    await expect(tip({ at_network_tip: "yes" })).rejects.toBeInstanceOf(ResponseError);
  });

  it("refuses an answer whose two amounts disagree, or that loses precision", async () => {
    const bad = fake({ getbalances: { ...balances, total_units: 150_000_001 } });
    await expect(new WalletClient(bad).getBalances()).rejects.toThrow(/disagree/);
    const big = fake({ getbalances: { ...balances, total: "90071992.54740993", total_units: 9_007_199_254_740_993 } });
    await expect(new WalletClient(big).getBalances()).rejects.toBeInstanceOf(ResponseError);
  });

  it("sends named parameters with amounts as decimal strings, after checking them", async () => {
    const t = fake({
      send: { txid: "ab".repeat(32), fee: "0.00001234", fee_units: 1_234, vsize: 4_000, fee_rate: 2 },
    });
    const w = new WalletClient(t, "regtest");
    const r = await w.send({ address: A.toUpperCase(), amount: 150_000_000n, feeRate: 2 });
    expect(r).toEqual({ txid: "ab".repeat(32), fee: 1_234n, vsize: 4_000, feeRate: 2 });
    expect(t.calls[0]).toEqual(["send", { address: A, amount: "1.5", fee_rate: 2 }]);
    await w.send({ address: A, amount: "0.00000001" });
    expect(t.calls[1]).toEqual(["send", { address: A, amount: "0.00000001" }]);

    await expect(w.send({ address: WAL8.addresses.MAIN, amount: "1" })).rejects.toBeInstanceOf(AddressError);
    await expect(w.send({ address: A, amount: "0" })).rejects.toBeInstanceOf(AmountError);
    await expect(w.send({ address: A, amount: 1.5 as unknown as bigint })).rejects.toBeInstanceOf(AmountError);
    await expect(w.send({ address: A, amount: "1", feeRate: 1_001 })).rejects.toBeInstanceOf(LtrError);
    await expect(w.send({ address: A, amount: "1", feeRate: 1.5 })).rejects.toBeInstanceOf(LtrError);
    expect(t.calls).toHaveLength(2);
  });

  it("sends a payment's request id, waits past the service's node timeout, and reads a repeat", async () => {
    // covers: finding X-1 (a payout repeated after a timeout paid twice)
    const send = { txid: "ab".repeat(32), fee: "0.00001234", fee_units: 1_234, vsize: 4_000, fee_rate: 2, repeated: true };
    // An older service (no request_ids in getwalletinfo): refused before anything is sent.
    const old = fake({ getwalletinfo: { loaded: false, network: "regtest" }, send });
    await expect(
      new WalletClient(old, "regtest").send({ address: A, amount: "1", requestId: "payout-1" }),
    ).rejects.toBeInstanceOf(RequestIdUnsupportedError);
    expect(old.calls.map((c) => c[0])).toEqual(["getwalletinfo"]);
    const t = fake({ getwalletinfo: { loaded: false, network: "regtest", request_ids: true }, send });
    const w = new WalletClient(t, "regtest");
    const r = await w.send({ address: A, amount: "1", requestId: "payout-2026-12-17:7" });
    expect(r.repeated).toBe(true);
    expect(t.calls[1]).toEqual(["send", { address: A, amount: "1", request_id: "payout-2026-12-17:7" }]);
    await w.send({ address: A, amount: "1", requestId: "payout-2" });
    expect(t.calls.map((c) => c[0])).toEqual(["getwalletinfo", "send", "send"]);
    for (const bad of ["", "with space", "é", "x".repeat(65)]) {
      await expect(w.send({ address: A, amount: "1", requestId: bad })).rejects.toBeInstanceOf(LtrError);
    }
    expect(t.calls).toHaveLength(3);
    expect(SEND_TIMEOUT_MS).toBeGreaterThan(60_000);
  });

  it("passes typed service errors through", async () => {
    const m = mockFetch((req) => rpcFailure(req, -13, "unlock needed"));
    const w = new WalletClient({ url: "http://127.0.0.1:1/", fetch: m.fetch, network: "regtest" });
    await expect(w.send({ address: A, amount: "1" })).rejects.toBeInstanceOf(WalletLockedError);
  });

  it("checks addresses the service hands out", async () => {
    const ok = new WalletClient(fake({ getnewaddress: A, getreceiveaddress: A }), "regtest");
    expect(await ok.getNewAddress("Till 1")).toBe(A);
    const wrongNet = new WalletClient(fake({ getreceiveaddress: WAL8.addresses.MAIN }), "regtest");
    await expect(wrongNet.getReceiveAddress()).rejects.toBeInstanceOf(ResponseError);
    await expect(ok.getNewAddress("bad\u202e")).rejects.toBeInstanceOf(TextError);
  });

  it("creates invoices with checked parameters and checks the answer", async () => {
    const t = fake({ createinvoice: invoiceJson() });
    const w = new WalletClient(t, "regtest");
    const inv = await w.createInvoice({ amount: "1.5", label: "Table 4", expiresIn: 900 });
    expect(t.calls[0]).toEqual(["createinvoice", { amount: "1.5", label: "Table 4", expires_in: 900 }]);
    expect(inv.amount).toBe(150_000_000n);
    expect(inv.received).toBe(0n);
    expect(inv.status).toBe("unpaid");
    expect(inv.uri).toBe(`lataris:${A}?amount=1.5&label=Table%204`);
  });

  it("refuses invoice parameters the service would refuse", () => {
    expect(() => invoiceParams({ amount: 4_999n })).toThrow(/dust/);
    expect(invoiceParams({ amount: 5_000n })).toEqual({ amount: "0.00005" });
    expect(() => invoiceParams({ amount: "1", expiresIn: 0 })).toThrow(LtrError);
    expect(() => invoiceParams({ amount: "1", expiresIn: 31_536_001 })).toThrow(LtrError);
    expect(() => invoiceParams({ amount: "1", label: "x".repeat(257) })).toThrow(TextError);
    const long = "付".repeat(256);
    expect(() => invoiceParams({ amount: "1", label: long, message: long }, "regtest")).toThrow(PaymentUriError);
    // Without a network the length is left to the service.
    expect(invoiceParams({ amount: "1", label: long, message: long }).label).toBe(long);
    expect(invoiceParams({ amount: "1", label: "" })).toEqual({ amount: "1" });
  });

  it("refuses an invoice whose link asks for something else", () => {
    expect(readInvoice(invoiceJson(), "regtest").id).toBe(7);
    expect(() => readInvoice(invoiceJson({ uri: `lataris:${A}?amount=15` }))).toThrow(/does not ask for/);
    expect(() => readInvoice(invoiceJson({ uri: `lataris:${A}` }))).toThrow(/does not ask for/);
    expect(() => readInvoice(invoiceJson({ uri: `lataris:${A}?amount=1.5&req-x=1` }))).toThrow(/not valid/);
    expect(() => readInvoice(invoiceJson(), "main")).toThrow(ResponseError);
    expect(() => readInvoice(invoiceJson({ status: "final" }))).toThrow(/unknown status/);
    expect(() => readInvoice(invoiceJson({ amount_units: 150_000_001 }))).toThrow(/disagree/);
    expect(() => readInvoice(invoiceJson({ id: "7" }))).toThrow(ResponseError);
    expect(() =>
      readInvoice(invoiceJson({ unconfirmed: "1.00000000", unconfirmed_units: 100_000_000 })),
    ).toThrow(/more unconfirmed/);
  });

  it("gets and lists invoices", async () => {
    const paid = invoiceJson({
      status: "paid",
      confirmations: 2,
      received: "1.50000000",
      received_units: 150_000_000,
      txids: ["cd".repeat(32)],
    });
    const w = new WalletClient(fake({ getinvoice: paid, listinvoices: [paid, invoiceJson({ id: 6 })] }), "regtest");
    const inv = await w.getInvoice(7);
    expect(isSettled(inv)).toBe(true);
    expect(invoiceStatusText(inv)).toEqual({ tone: "ok", text: "Paid · 2 confirmations" });
    expect((await w.listInvoices()).map((i) => i.id)).toEqual([7, 6]);
    await expect(w.getInvoice(0)).rejects.toBeInstanceOf(LtrError);
    await expect(w.getInvoice(1.5)).rejects.toBeInstanceOf(LtrError);
  });

  it("works over HTTP end to end with a mocked service", async () => {
    const m = mockFetch((req) => {
      const body = req.body as { method: string };
      if (body.method === "createinvoice") return rpcResult(req, invoiceJson());
      return json({}, 500);
    });
    const w = new WalletClient({ url: "http://127.0.0.1:47534/", fetch: m.fetch, network: "regtest" });
    const inv = await w.createInvoice({ amount: 150_000_000n, label: "Table 4" });
    expect(inv.id).toBe(7);
    expect((m.calls[0]?.body as { params: unknown }).params).toEqual({ amount: "1.5", label: "Table 4" });
  });
});

describe("invoice status in words (never final, never paid before a block)", () => {
  const s = (status: string, late = false, confirmations = 0) =>
    invoiceStatusText({ status: status as "paid", late, confirmations });
  it("matches the web wallet's wording", () => {
    expect(s("unpaid").text).toBe("Waiting for payment");
    expect(s("pending").text).toBe("Payment seen, not in a block yet");
    expect(s("pending", true).text).toBe("Payment seen after it expired, not in a block yet");
    expect(s("paid", false, 1)).toEqual({ tone: "ok", text: "Paid · 1 confirmation" });
    expect(s("paid", true, 3)).toEqual({ tone: "warn", text: "Paid, after it expired · 3 confirmations" });
    expect(s("underpaid", true, 1).text).toBe("Underpaid, after it expired · 1 confirmation");
    expect(s("overpaid", false, 2).tone).toBe("ok");
    expect(s("expired")).toEqual({ tone: "muted", text: "Expired unpaid" });
    for (const st of ["unpaid", "pending", "paid", "underpaid", "overpaid", "expired"]) {
      expect(s(st, false, 9).text.toLowerCase()).not.toMatch(/final|guarantee|irreversible/);
    }
    expect(isSettled({ status: "pending" })).toBe(false);
    expect(isSettled({ status: "underpaid" })).toBe(false);
  });
});
