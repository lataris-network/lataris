import { describe, expect, it } from "vitest";
import { backoffMs, type FollowEnv, fetchInvoice, follow, type Invoice, InvoiceError, isOver, isPaid, isStale, FOLLOW_AFTER_EXPIRY, FOLLOW_AFTER_PAID_MS, missingUnits, PAID_PAUSE_MS, parseInvoice, payUri, REQUEST_LIMIT_MS, safeReturnUrl, secondsLeft, STALE_AFTER_MS, STATES, tokenFromPath, UNHELD_PAUSE_MS, mayAskForMoney, troubleAfter } from "./invoice";

const TOKEN = "ab".repeat(32);

/** An answer as ltr-walletd's pay.rs writes it. */
function answer(over: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    state: "waiting",
    status: "unpaid",
    late: false,
    network: "main",
    amount: "1.50000000",
    amount_units: 150_000_000,
    received: "0.00000000",
    received_units: 0,
    unconfirmed_units: 0,
    address: "lt1qexampleaddress",
    uri: "lataris:lt1qexampleaddress?amount=1.5",
    created: 1_000,
    expires: 4_600,
    now: 1_010,
    confirmations: 0,
    confirmations_needed: 10,
    reference: "1042",
    text: "Two coffees",
    shop_name: "Corner Café",
    return_url: "https://shop.example/orders/1042",
    version: "0123456789abcdef",
    ...over,
  };
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
}

describe("reading the listener's answer", () => {
  it("reads every state the listener names", () => {
    for (const state of STATES) expect(parseInvoice(answer({ state })).state).toBe(state);
  });

  it("reads a state it does not know as unknown, never as waiting, and keeps the raw status nowhere", () => {
    for (const state of ["refunded", "", null, 7, "Waiting", "unknown"]) expect(parseInvoice(answer({ state })).state).toBe("unknown");
    const inv = parseInvoice(answer({ state: "refunded", status: "refunded" }));
    expect(JSON.stringify(inv, (_k, v) => (typeof v === "bigint" ? v.toString() : v))).not.toContain("refunded");
  });

  it("reads an unknown state whose answer has no address or link", () => {
    const inv = parseInvoice(answer({ state: "refunded", address: null, uri: null }));
    expect([inv.state, inv.address, inv.uri]).toEqual(["unknown", "", ""]);
    expect(() => parseInvoice(answer({ address: null }))).toThrow(InvoiceError);
  });

  it("keeps the amounts exact, in units", () => {
    const inv = parseInvoice(answer({ amount_units: 2_100_000_000_000_000, received_units: 12_345_678 }));
    expect(inv.amountUnits).toBe(2_100_000_000_000_000n);
    expect(inv.receivedUnits).toBe(12_345_678n);
  });

  it("takes the shop's name, text and link only when they are there", () => {
    const inv = parseInvoice(answer({ shop_name: null, text: null, return_url: null }));
    expect([inv.shopName, inv.text, inv.returnUrl]).toEqual([null, null, null]);
    expect(parseInvoice(answer()).returnUrl).toBe("https://shop.example/orders/1042");
  });

  it("links back only to https (or http on this computer), never to a script or data address", () => {
    expect(safeReturnUrl("javascript:alert(1)")).toBeNull();
    expect(safeReturnUrl("data:text/html,x")).toBeNull();
    expect(safeReturnUrl("http://shop.example/")).toBeNull();
    expect(safeReturnUrl("http://127.0.0.1:8080/o")).toBe("http://127.0.0.1:8080/o");
    expect(safeReturnUrl("not a url")).toBeNull();
  });

  it("refuses an answer that is not an invoice", () => {
    expect(() => parseInvoice(null)).toThrow(InvoiceError);
    expect(() => parseInvoice({})).toThrow(InvoiceError);
    expect(() => parseInvoice(answer({ amount_units: "150" }))).toThrow(InvoiceError);
    expect(() => parseInvoice(answer({ amount_units: -1 }))).toThrow(InvoiceError);
  });

  it("reads the token from /i/<token> only", () => {
    expect(tokenFromPath(`/i/${TOKEN}`)).toBe(TOKEN);
    expect(tokenFromPath(`/i/${TOKEN}/`)).toBe(TOKEN);
    expect(tokenFromPath("/i/short")).toBeNull();
    expect(tokenFromPath(`/x/${TOKEN}`)).toBeNull();
    expect(tokenFromPath(`/i/${TOKEN.toUpperCase()}`)).toBeNull();
  });
});

describe("asking the listener", () => {
  it("asks for the invoice, then waits on its version", async () => {
    const seen: string[] = [];
    const fetchImpl = (async (url: string) => {
      seen.push(url);
      return jsonResponse(answer());
    }) as unknown as typeof fetch;
    await fetchInvoice(TOKEN, { fetchImpl });
    await fetchInvoice(TOKEN, { wait: "0123456789abcdef", fetchImpl });
    expect(seen).toEqual([`/api/invoice/${TOKEN}`, `/api/invoice/${TOKEN}?wait=0123456789abcdef`]);
  });

  it("names each error by its reason, and an unreadable failure by its status", async () => {
    for (const reason of ["not_found", "rate_limited", "unavailable", "bad_request"] as const) {
      const fetchImpl = (async () => jsonResponse({ error: "x", reason }, 400)) as unknown as typeof fetch;
      await expect(fetchInvoice(TOKEN, { fetchImpl })).rejects.toMatchObject({ reason });
    }
    const html = (async () => new Response("<html>", { status: 404 })) as unknown as typeof fetch;
    await expect(fetchInvoice(TOKEN, { fetchImpl: html })).rejects.toMatchObject({ reason: "not_found" });
    const busy = (async () => new Response("", { status: 429 })) as unknown as typeof fetch;
    await expect(fetchInvoice(TOKEN, { fetchImpl: busy })).rejects.toMatchObject({ reason: "rate_limited" });
    const bad = (async () => new Response("", { status: 502 })) as unknown as typeof fetch;
    await expect(fetchInvoice(TOKEN, { fetchImpl: bad })).rejects.toMatchObject({ reason: "unavailable" });
  });

  it("tells a connection that fails from a service that cannot see payments", async () => {
    const fetchImpl = (async () => {
      throw new TypeError("network");
    }) as unknown as typeof fetch;
    await expect(fetchInvoice(TOKEN, { fetchImpl })).rejects.toMatchObject({ reason: "no_answer" });
  });
});

describe("final states", () => {
  const base = parseInvoice(answer());
  it("is paid with all the confirmations asked for only", () => {
    expect(isPaid({ ...base, state: "confirmed" })).toBe(true);
    expect(isPaid({ ...base, state: "overpaid", confirmations: base.confirmationsNeeded })).toBe(true);
    expect(isPaid({ ...base, state: "overpaid", confirmations: base.confirmationsNeeded - 1 })).toBe(false);
    for (const state of ["waiting", "mempool", "confirming", "underpaid", "expired", "unknown"] as const) expect(isPaid({ ...base, state, confirmations: 99 }), state).toBe(false);
  });
  it("is over an hour after an expiry with nothing received", () => {
    expect(isOver({ ...base, state: "expired", now: base.expires + FOLLOW_AFTER_EXPIRY })).toBe(true);
    // A payment sent in the last moments is seen after the expiry: the page still asks.
    expect(isOver({ ...base, state: "expired", now: base.expires + 5 })).toBe(false);
  });
  it("keeps asking in every other state, and after an expiry with money in it", () => {
    for (const state of ["waiting", "mempool", "confirming", "confirmed", "underpaid", "overpaid", "unknown"] as const) expect(isOver({ ...base, state }), state).toBe(false);
    expect(isOver({ ...base, state: "expired", receivedUnits: 5n, now: base.expires + FOLLOW_AFTER_EXPIRY })).toBe(false);
  });
});

describe("the payment link for what is still to pay", () => {
  const plain = (u: bigint) => String(Number(u) / 1e8);
  const inv = (uri: string, receivedUnits: bigint) => ({ uri, amountUnits: 150_000_000n, receivedUnits });
  it("is the listener's own while nothing has arrived", () => {
    expect(payUri(inv("lataris:lt1q?amount=1.5&label=1042", 0n), plain)).toBe("lataris:lt1q?amount=1.5&label=1042");
  });
  it("asks for the missing part only once a part has arrived", () => {
    expect(payUri(inv("lataris:lt1q?amount=1.5&label=1042", 100_000_000n), plain)).toBe("lataris:lt1q?amount=0.5&label=1042");
    expect(payUri(inv("lataris:lt1q?label=a%26amount=9&amount=1.5", 100_000_000n), plain)).toBe("lataris:lt1q?label=a%26amount=9&amount=0.5");
    expect(payUri(inv("lataris:lt1q?label=1042", 100_000_000n), plain)).toBe("lataris:lt1q?label=1042&amount=0.5");
    expect(payUri(inv("lataris:lt1q", 100_000_000n), plain)).toBe("lataris:lt1q?amount=0.5");
  });
});

describe("the countdown", () => {
  it("runs against the listener's clock, not the visitor's", () => {
    const inv = { expires: 4_600, now: 1_000 };
    // The visitor's clock may say any date: only the time since the answer counts.
    const received = 1_900_000_000_000;
    expect(secondsLeft(inv, received, received)).toBe(3_600);
    expect(secondsLeft(inv, received, received + 600_000)).toBe(3_000);
    expect(secondsLeft(inv, received, received + 3_600_000)).toBe(0);
    expect(secondsLeft(inv, received, received + 9_999_000)).toBe(0);
  });
  it("does not run backwards when the visitor's clock is set back", () => {
    expect(secondsLeft({ expires: 100, now: 40 }, 5_000_000, 1_000)).toBe(60);
  });
  it("rounds up, so it never shows 0:00 before the end", () => {
    expect(secondsLeft({ expires: 11, now: 10 }, 0, 100)).toBe(1);
  });
});

describe("an answer that has grown old", () => {
  const at = { wall: 1_000_000, mono: 50_000 };
  it("is fresh while the waiting requests are answered, their pause included", () => {
    expect(isStale(at, at)).toBe(false);
    expect(isStale(at, { wall: at.wall + 25_000 + UNHELD_PAUSE_MS, mono: at.mono + 25_000 + UNHELD_PAUSE_MS })).toBe(false);
    expect(isStale(at, { wall: at.wall + STALE_AFTER_MS - 1, mono: at.mono + STALE_AFTER_MS - 1 })).toBe(false);
  });
  it("is stale once nothing was heard for longer, by either clock", () => {
    expect(isStale(at, { wall: at.wall + STALE_AFTER_MS, mono: at.mono + STALE_AFTER_MS })).toBe(true);
    // Asleep: a browser may stop its own clock meanwhile, the device's clock goes on.
    expect(isStale(at, { wall: at.wall + 3_600_000, mono: at.mono + 10 })).toBe(true);
    // The device's clock was set back meanwhile.
    expect(isStale(at, { wall: at.wall - 86_400_000, mono: at.mono + 3_600_000 })).toBe(true);
  });
});

describe("the states that ask for money", () => {
  it("are those with something left to pay, and no others: only these grow old on the screen", () => {
    expect([...STATES, "unknown" as const].filter((state) => mayAskForMoney({ state }))).toEqual(["waiting", "mempool", "underpaid"]);
  });
});

describe("what is missing", () => {
  const inv = (amount: bigint, received: bigint) => ({ amountUnits: amount, receivedUnits: received });
  it("is the amount less what arrived, never negative", () => {
    expect(missingUnits(inv(150_000_000n, 100_000_000n))).toBe(50_000_000n);
    expect(missingUnits(inv(150_000_000n, 150_000_000n))).toBe(0n);
    expect(missingUnits(inv(150_000_000n, 200_000_000n))).toBe(0n);
  });
});

describe("what stands between the page and an answer", () => {
  it("is the service's own word first: a connection that fails after it changes nothing", () => {
    expect(troubleAfter("none", "no_answer")).toBe("connection");
    expect(troubleAfter("none", "rate_limited")).toBe("connection");
    expect(troubleAfter("connection", "unavailable")).toBe("unseen");
    expect(troubleAfter("unseen", "no_answer")).toBe("unseen");
    expect(troubleAfter("unseen", "rate_limited")).toBe("unseen");
  });
});

describe("back-off", () => {
  it("doubles from 2 s to 60 s", () => {
    expect([1, 2, 3, 4, 5, 6, 7, 20].map((n) => backoffMs(n))).toEqual([2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000, 60_000]);
  });
  it("waits at least the floor", () => {
    expect(backoffMs(1, 15_000)).toBe(15_000);
    expect(backoffMs(7, 15_000)).toBe(60_000);
  });
});

/** A scripted surrounding: answers in order, sleeps recorded and resolved by the test. */
function harness(script: (Invoice | InvoiceError)[]) {
  const asked: (string | undefined)[] = [];
  const sleeps: number[] = [];
  const got: Invoice[] = [];
  const events: string[] = [];
  const limits: { ms: number; cb: () => void; on: boolean }[] = [];
  let clock = 123;
  let hidden = false;
  let visibility: () => void = () => {};
  let next = 0;
  const wake: (() => void)[] = [];
  const env: FollowEnv = {
    fetchInvoice: (async (_t: string, o: { wait?: string; signal?: AbortSignal } = {}) => {
      asked.push(o.wait);
      const item = script[next++];
      if (!item) {
        // Nothing more scripted: hold like the listener does until aborted.
        return new Promise((_ok, fail) => o.signal?.addEventListener("abort", () => fail(new DOMException("aborted", "AbortError"))));
      }
      if (item instanceof InvoiceError) throw item;
      return item;
    }) as unknown as FollowEnv["fetchInvoice"],
    sleep: (ms, signal) =>
      new Promise((resolve) => {
        sleeps.push(ms);
        if (signal.aborted) return resolve();
        const done = () => resolve();
        wake.push(done);
        signal.addEventListener("abort", done);
      }),
    after: (ms, cb) => {
      const l = { ms, cb, on: true };
      limits.push(l);
      return () => {
        l.on = false;
      };
    },
    hidden: () => hidden,
    onVisibility: (cb) => {
      visibility = cb;
      return () => {};
    },
    clock: () => clock,
  };
  const f = follow(TOKEN, { onInvoice: (i) => got.push(i), onGone: () => events.push("gone"), onRetry: (r) => events.push(`retry:${r}`) }, env);
  const tick = () => new Promise((r) => setTimeout(r, 0));
  return {
    f,
    asked,
    sleeps,
    got,
    events,
    tick,
    /** Lets the time limit of the request under way pass. */
    runOut: () => limits.filter((l) => l.on).forEach((l) => l.cb()),
    limits,
    pass: (ms: number) => {
      clock += ms;
    },
    wakeAll: () => wake.splice(0).forEach((w) => w()),
    setHidden: (h: boolean) => {
      hidden = h;
      visibility();
    },
  };
}

const inv = (over: Record<string, unknown> = {}) => parseInvoice(answer(over));

describe("following an invoice", () => {
  it("asks again with the version of each answer", async () => {
    const h = harness([inv({ version: "aaaaaaaaaaaaaaaa" }), inv({ version: "bbbbbbbbbbbbbbbb", state: "mempool" })]);
    await h.tick();
    await h.tick();
    expect(h.asked).toEqual([undefined, "aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb"]);
    expect(h.got.map((i) => i.state)).toEqual(["waiting", "mempool"]);
    h.f.stop();
  });

  it("asks for a paid invoice once a minute, without holding a request, and shows a payment taken back", async () => {
    const paid = inv({ state: "confirmed", confirmations: 10, version: "cccccccccccccccc" });
    const back = inv({ state: "mempool", version: "dddddddddddddddd" });
    const h = harness([inv({ state: "mempool", version: "aaaaaaaaaaaaaaaa" }), paid, paid, back]);
    await h.tick();
    await h.tick();
    expect(h.asked).toEqual([undefined, "aaaaaaaaaaaaaaaa"]);
    for (let i = 0; i < 2; i++) {
      expect(h.sleeps.at(-1)).toBe(PAID_PAUSE_MS);
      h.pass(PAID_PAUSE_MS);
      h.wakeAll();
      await h.tick();
      await h.tick();
    }
    expect(h.got.map((i) => i.state)).toEqual(["mempool", "confirmed", "confirmed", "mempool"]);
    // Followed as before from here on: the request waits for the next change.
    expect(h.asked).toEqual([undefined, "aaaaaaaaaaaaaaaa", undefined, undefined, "dddddddddddddddd"]);
    h.f.stop();
  });

  it("stops asking for a paid invoice after an hour", async () => {
    for (const over of [{ state: "confirmed", confirmations: 10 }, { state: "overpaid", confirmations: 10, received_units: 200_000_000 }]) {
      const paid = inv(over);
      const h = harness(Array.from({ length: 100 }, () => paid));
      await h.tick();
      for (let i = 0; i < 80; i++) {
        h.pass(PAID_PAUSE_MS);
        h.wakeAll();
        await h.tick();
      }
      expect(h.asked).toHaveLength(FOLLOW_AFTER_PAID_MS / PAID_PAUSE_MS + 1);
      h.f.stop();
    }
  });

  it("asks for a paid invoice at once when the tab is shown again", async () => {
    const paid = inv({ state: "confirmed", confirmations: 10 });
    const h = harness([paid, inv({ state: "confirming", confirmations: 1 })]);
    await h.tick();
    h.setHidden(true);
    await h.tick();
    expect(h.asked).toHaveLength(1);
    h.setHidden(false);
    await h.tick();
    await h.tick();
    expect(h.got.map((i) => i.state)).toEqual(["confirmed", "confirming"]);
    h.f.stop();
  });

  it("stops asking when expired with nothing received, but not when expired with money in it", async () => {
    const a = harness([inv({ state: "expired", now: Number(answer().expires) + FOLLOW_AFTER_EXPIRY }), inv()]);
    await a.tick();
    await a.tick();
    expect(a.asked).toHaveLength(1);
    a.f.stop();
    const b = harness([inv({ state: "expired", received_units: 100 }), inv()]);
    await b.tick();
    await b.tick();
    expect(b.asked.length).toBeGreaterThan(1);
    b.f.stop();
  });

  it("pauses when a waiting request is answered at once with nothing new, and never asks in a tight loop", async () => {
    const same = inv({ version: "aaaaaaaaaaaaaaaa" });
    const h = harness([same, same, same]);
    await h.tick();
    await h.tick();
    expect(h.asked).toEqual([undefined, "aaaaaaaaaaaaaaaa"]);
    expect(h.sleeps).toEqual([10_000]);
    h.wakeAll();
    await h.tick();
    expect(h.asked).toHaveLength(3);
    h.f.stop();
  });

  it("backs off on errors, doubling, and goes on", async () => {
    const e = new InvoiceError("unavailable");
    const h = harness([e, e, e, inv()]);
    for (let i = 0; i < 4; i++) {
      await h.tick();
      h.wakeAll();
    }
    await h.tick();
    expect(h.sleeps.slice(0, 3)).toEqual([2_000, 4_000, 8_000]);
    expect(h.events.slice(0, 3)).toEqual(["retry:unavailable", "retry:unavailable", "retry:unavailable"]);
    expect(h.got).toHaveLength(1);
    h.f.stop();
  });

  it("waits at least 15 s after rate_limited", async () => {
    const h = harness([new InvoiceError("rate_limited"), inv()]);
    await h.tick();
    expect(h.sleeps).toEqual([15_000]);
    expect(h.events).toEqual(["retry:rate_limited"]);
    h.f.stop();
  });

  it("stops at not_found and at bad_request", async () => {
    for (const reason of ["not_found", "bad_request"] as const) {
      const h = harness([new InvoiceError(reason), inv()]);
      await h.tick();
      await h.tick();
      expect(h.events).toEqual(["gone"]);
      expect(h.asked).toHaveLength(1);
      h.f.stop();
    }
  });

  it("pauses while the tab is hidden and asks at once when it is shown", async () => {
    const h = harness([inv({ version: "aaaaaaaaaaaaaaaa" })]);
    await h.tick();
    expect(h.asked).toEqual([undefined, "aaaaaaaaaaaaaaaa"]); // the second is held
    h.setHidden(true);
    await h.tick();
    await h.tick();
    expect(h.asked).toHaveLength(2); // nothing asked while hidden
    expect(h.sleeps.at(-1)).toBeGreaterThan(60_000);
    h.setHidden(false);
    await h.tick();
    await h.tick();
    expect(h.asked).toHaveLength(3);
    expect(h.asked[2]).toBe("aaaaaaaaaaaaaaaa");
    h.f.stop();
  });

  it("gives up on a request that hangs, says so, and asks anew", async () => {
    expect(REQUEST_LIMIT_MS).toBeGreaterThan(25_000);
    expect(REQUEST_LIMIT_MS).toBeLessThan(STALE_AFTER_MS);
    const h = harness([inv({ version: "aaaaaaaaaaaaaaaa" })]);
    await h.tick();
    expect(h.asked).toHaveLength(2); // the second is held
    expect(h.limits.map((l) => [l.ms, l.on])).toEqual([[REQUEST_LIMIT_MS, false], [REQUEST_LIMIT_MS, true]]);
    h.runOut();
    await h.tick();
    await h.tick();
    expect(h.events).toEqual(["retry:no_answer"]);
    expect(h.asked).toHaveLength(3);
    h.f.stop();
  });

  it("asks at once when told to, without counting it as trouble", async () => {
    const h = harness([inv({ version: "aaaaaaaaaaaaaaaa" })]);
    await h.tick();
    h.f.askNow();
    await h.tick();
    await h.tick();
    expect(h.asked).toEqual([undefined, "aaaaaaaaaaaaaaaa", "aaaaaaaaaaaaaaaa"]);
    expect(h.events).toEqual([]);
    h.f.stop();
  });

  it("asks nothing after stop()", async () => {
    const h = harness([inv(), inv()]);
    h.f.stop();
    await h.tick();
    await h.tick();
    expect(h.asked.length).toBeLessThanOrEqual(1);
  });
});
