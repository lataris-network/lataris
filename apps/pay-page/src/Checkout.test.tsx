import { LOCALES } from "@ltr/ui-kit";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { plainAmount } from "./amounts";
import { Checkout } from "./Checkout";
import { clock } from "./countdown";
import { describeState } from "./describe";
import { en } from "./i18n/en";
import { textsFor } from "./i18n/text";
import { type Invoice, parseInvoice, STATES, type Trouble } from "./invoice";
import { qrModules } from "./qr";

const ADDRESS = "lt1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";
function make(over: Record<string, unknown> = {}): Invoice {
  return parseInvoice({
    state: "waiting", late: false, network: "main", amount_units: 150_000_000, received_units: 0, unconfirmed_units: 0,
    address: ADDRESS, uri: `lataris:${ADDRESS}?amount=1.5`, created: 0, expires: 900, now: 10, confirmations: 0, confirmations_needed: 10,
    reference: "1042", text: "Two coffees", shop_name: "Corner Café", return_url: "https://shop.example/o/1042", version: "0123456789abcdef", ...over,
  });
}
const html = (inv: Invoice, left = 600, locale: Parameters<typeof textsFor>[0] = "en", stale = false, trouble: Trouble = "none") =>
  renderToStaticMarkup(<Checkout inv={inv} left={left} x={textsFor(locale)} stale={stale} trouble={trouble} onCopied={() => {}} />);

describe("the amount", () => {
  it("is exact and plain for the wallet's field", () => {
    expect(plainAmount(150_000_000n)).toBe("1.5");
    expect(plainAmount(1n)).toBe("0.00000001");
    expect(plainAmount(2_100_000_000_000_000n)).toBe("21000000");
    expect(plainAmount(123_456_789n)).toBe("1.23456789");
  });
  it("is shown whole, never rounded", () => {
    expect(html(make({ amount_units: 123_456_789 }))).toContain("23");
    const text = html(make({ amount_units: 123_456_789 })).replace(/<[^>]+>/g, "");
    expect(text.replace(/[\s\u00a0]/g, "")).toContain("1.234567" + "89");
  });
});

describe("the clock", () => {
  it("writes minutes, hours and never a negative", () => {
    expect([clock(0), clock(5), clock(65), clock(3600), clock(3725), clock(2_592_000), clock(-4)]).toEqual(["0:00", "0:05", "1:05", "1:00:00", "1:02:05", "720:00:00", "0:00"]);
  });
});

describe("the QR code", () => {
  it("encodes the payment link, with a quiet zone, and says so when it cannot", () => {
    const qr = qrModules(`lataris:${ADDRESS}?amount=1.5`);
    expect(qr?.size).toBeGreaterThan(29);
    expect(qr?.path.startsWith("M")).toBe(true);
    // no dark module inside the 4-module border
    const coords = [...(qr?.path ?? "").matchAll(/M(\d+) (\d+)h/g)].map((m) => [Number(m[1]), Number(m[2])] as const);
    for (const [x, y] of coords) expect(Math.min(x, y)).toBeGreaterThanOrEqual(4);
    expect(qrModules("付".repeat(2000))).toBeNull();
    expect(html(make({ uri: `lataris:${ADDRESS}?label=${"付".repeat(2000)}` }))).toContain("too long");
  });
  it("draws black modules on white", () => {
    const h = html(make());
    expect(h).toContain('fill="#fff"');
    expect(h).toContain('fill="#000"');
  });
});

describe("each state's rendering", () => {
  const x = textsFor("en");
  const text = (inv: Invoice, left = 600) => html(inv, left).replace(/<[^>]+>/g, " ").replace(/[ \n]+/g, " ");
  it("waiting: the countdown, the QR code, the address, the copy buttons and the wallet link", () => {
    const h = html(make());
    expect(h).toContain("Waiting for your payment.");
    expect(h).toContain("10:00");
    expect(h).toContain('role="img"');
    expect(h).toContain("Copy address");
    expect(h).toContain("Copy amount");
    expect(h).toContain(`href="lataris:${ADDRESS}?amount=1.5"`);
    expect(h).toContain("Corner");
    expect(h).toContain("Two coffees");
  });
  it("mempool: seen, waiting for confirmation", () => {
    expect(text(make({ state: "mempool" }))).toContain("Payment seen. Waiting for confirmation.");
  });
  it("mempool with the whole amount on its way: no code and no address, so nobody pays twice", () => {
    const h = html(make({ state: "mempool", received_units: 150_000_000, unconfirmed_units: 150_000_000 }));
    expect(h).not.toContain('role="img"');
    expect(h).not.toContain("Copy address");
    expect(h).toContain("Return to the shop");
    // Nothing is missing, so nothing is said to be.
    for (const part of ["Not paid in full.", "Still missing", "too small to send"]) expect(h, part).not.toContain(part);
  });
  it("mempool with a part of the amount: what is missing, and a code for that part only", () => {
    const h = html(make({ state: "mempool", received_units: 100_000_000, unconfirmed_units: 100_000_000 }));
    expect(h).toContain("Payment seen.");
    expect(h).toContain("Not paid in full.");
    expect(h).toContain("Still missing: 0.5\u00a0LTR");
    expect(h).toContain(`href="lataris:${ADDRESS}?amount=0.5"`);
    expect(h).not.toContain("?amount=1.5");
  });
  it("waiting with no time left asks for nothing, before the listener has said so", () => {
    const h = html(make(), 0);
    expect(h).toContain("Do not pay to this address any more.");
    expect(h).not.toContain('role="img"');
    expect(h).not.toContain("Copy address");
  });
  it("confirming: n of m, no payment form", () => {
    const h = html(make({ state: "confirming", confirmations: 3 }));
    expect(h).toContain("Confirmations: 3 of 10.");
    expect(h).not.toContain("Copy address");
  });
  it("confirmed: paid, with the way back to the shop", () => {
    const h = html(make({ state: "confirmed", confirmations: 10 }));
    expect(h).toContain("Paid.");
    expect(h).toContain('href="https://shop.example/o/1042"');
    expect(h).toContain("Return to the shop");
    expect(h).not.toContain('role="img"');
  });
  it("confirmed without a return URL: no link", () => {
    expect(html(make({ state: "confirmed", return_url: null }))).not.toContain("Return to the shop");
  });
  it("underpaid: what arrived, what is missing, the same address", () => {
    const t = text(make({ state: "underpaid", received_units: 100_000_000 }));
    expect(t).toContain("Received so far: 1\u00a0LTR");
    expect(t).toContain("Still missing: 0.5\u00a0LTR");
    expect(t).toContain("Pay the rest to the same address.");
    const h = html(make({ state: "underpaid", received_units: 100_000_000 }));
    expect(h).toContain(ADDRESS.slice(0, 4));
    expect(h).toContain(`href="lataris:${ADDRESS}?amount=0.5"`);
  });
  it("underpaid by less than can be sent: ask the shop, no code", () => {
    const h = html(make({ state: "underpaid", received_units: 149_999_000 }));
    expect(h).toContain("too small to send: ask the shop");
    expect(h).not.toContain('role="img"');
  });
  it("underpaid after the time is over: ask the shop first", () => {
    expect(text(make({ state: "underpaid", received_units: 100_000_000 }), 0)).toContain("ask the shop before you pay the rest");
    expect(html(make({ state: "underpaid", received_units: 100_000_000 }), 0)).not.toContain('role="img"');
  });
  it("overpaid: paid only with its confirmations; ask the shop about the difference", () => {
    const early = text(make({ state: "overpaid", received_units: 200_000_000, confirmations: 2 }));
    expect(early).not.toContain("Paid.");
    expect(early).toContain("Confirmations: 2 of 10.");
    const t = text(make({ state: "overpaid", received_units: 200_000_000, confirmations: 10 }));
    expect(t).toContain("Paid.");
    expect(t).toContain("2\u00a0LTR arrived, more than the amount of 1.5\u00a0LTR.");
    expect(t).toContain("Ask the shop about the difference.");
  });
  it("expired: do not pay any more, no QR code, the way back", () => {
    const h = html(make({ state: "expired" }), 0);
    expect(h.replace(/<[^>]+>/g, "")).toContain("This payment request has expired. Do not pay to this address any more.");
    expect(h).not.toContain('role="img"');
    expect(h).toContain("Return to the shop");
  });
  it("a late payment says so beside the state", () => {
    expect(text(make({ state: "mempool", late: true }))).toContain("The payment arrived after the time to pay had ended.");
    // The first part came late, and the shop may still take the rest.
    for (const left of [600, 0]) {
      const part = text(make({ state: "underpaid", received_units: 100_000_000, late: true }), left);
      expect(part).toContain("Not paid in full.");
      expect(part).toContain("The payment arrived after the time to pay had ended. The shop decides whether to accept it.");
    }
  });
  it("in blocks after the time to pay: received, never \"Paid.\", and the shop decides", () => {
    for (const over of [{ state: "confirmed", received_units: 150_000_000 }, { state: "overpaid", received_units: 200_000_000 }]) {
      const h = html(make({ ...over, confirmations: 10, late: true }), 0);
      expect(h).toContain("Payment received after the time to pay had ended. The shop decides whether to accept it.");
      expect(h).not.toContain("Paid.");
      expect(h).not.toContain("The payment arrived after");
      expect(h).toContain("Return to the shop");
      expect(describeState(make({ ...over, confirmations: 10, late: true }), 0, x)).toMatchObject({ tone: "info", showPay: false });
    }
    expect(text(make({ state: "overpaid", received_units: 200_000_000, confirmations: 10, late: true }), 0)).toContain("Ask the shop about the difference.");
  });
  it("an unknown state: the payment cannot be shown, ask the shop, and nothing to pay with", () => {
    for (const over of [{}, { received_units: 100_000_000 }, { address: null, uri: null }]) {
      const inv = make({ state: "mystery", ...over });
      const h = html(inv);
      expect(text(inv)).toContain("This payment cannot be shown. Ask the shop.");
      expect(h).not.toContain("Waiting for your payment.");
      expect(h).not.toContain('role="img"');
      expect(h).not.toContain("lataris:");
      expect(h).not.toContain(ADDRESS.slice(0, 4));
      expect(h).not.toContain("Copy a");
      expect(h).not.toContain("Time left to pay");
      expect(h).toContain("Return to the shop");
    }
    expect(describeState(make({ state: "mystery" }), 100, x)).toMatchObject({ kind: "failed", showPay: false, showCountdown: false });
  });
  it("an answer that has grown old: no code, address or link until a fresh one, in every state that asks for money", () => {
    for (const over of [{}, { state: "underpaid", received_units: 100_000_000 }, { state: "mempool", received_units: 100_000_000, unconfirmed_units: 100_000_000 }]) {
      expect(html(make(over))).toContain("lataris:");
      const h = html(make(over), 600, "en", true);
      expect(h).toContain("The code and the address are hidden until this page knows the state of the payment again.");
      expect(h).not.toContain('role="img"');
      expect(h).not.toContain("lataris:");
      expect(h).not.toContain(ADDRESS.slice(0, 4));
      expect(h).not.toContain("Copy a");
    }
    expect(html(make({ state: "confirmed" }), 600, "en", true)).not.toContain("are hidden");
  });
  it("the shop's service cannot see payments: asks for nothing, and says neither that it waits nor that it expired", () => {
    const partly = { received_units: 100_000_000, unconfirmed_units: 100_000_000 };
    for (const over of [{}, { dropped: true }, { state: "underpaid", received_units: 100_000_000 }, { state: "mempool", ...partly }]) {
      for (const left of [600, 0]) {
        const h = html(make(over), left, "en", false, "unseen");
        expect(h).toContain(en["err.retry"]);
        expect(h.split(en["err.retry"])).toHaveLength(2);
        for (const part of ["Waiting for your payment.", "expired", "Time left to pay", "How to pay", "Show how to pay", 'role="img"', "lataris:", ADDRESS.slice(0, 4), "Copy a", "Pay the rest"]) {
          expect(h, part).not.toContain(part);
        }
      }
    }
    // Nothing left to pay: what was said stays, with the notice beside it.
    for (const [over, says] of [
      [{ state: "mempool", received_units: 150_000_000, unconfirmed_units: 150_000_000 }, "Payment seen. Waiting for confirmation."],
      [{ state: "confirming", received_units: 150_000_000, confirmations: 3 }, "Confirmations: 3 of 10."],
      [{ state: "confirmed", received_units: 150_000_000, confirmations: 10 }, "Paid."],
      [{ state: "expired" }, "Do not pay to this address any more."],
    ] as const) {
      const h = html(make(over), 0, "en", false, "unseen");
      expect(h).toContain(says);
      expect(h).toContain(en["err.retry"]);
    }
  });
  it("this device does not reach the service: the code stays for a while, with the notice", () => {
    const h = html(make(), 600, "en", false, "connection");
    expect(h).toContain("lataris:");
    expect(h).toContain("Waiting for your payment.");
    expect(h).toContain(en["err.retry"]);
  });
  it("a payment seen before that is gone: look in the wallet first, and no code before the payer asks", () => {
    const gone = make({ dropped: true });
    const h = html(gone);
    expect(text(gone)).toContain("A payment was seen, but it is no longer on the network. The shop has not received it.");
    expect(text(gone)).toContain("Look in your wallet before you pay again.");
    expect(h).toContain("Show how to pay</button>");
    expect(h).not.toContain("Waiting for your payment.");
    const part = make({ state: "underpaid", received_units: 100_000_000, dropped: true });
    expect(text(part)).toContain("Still missing: 0.5\u00a0LTR");
    expect(text(part)).toContain("Look in your wallet before you pay again.");
    expect(text(part)).not.toContain("Pay the rest");
    for (const inv of [gone, part, make({ state: "mempool", received_units: 100_000_000, unconfirmed_units: 100_000_000, dropped: true })]) {
      expect(html(inv)).not.toContain('role="img"');
      expect(html(inv)).not.toContain("lataris:");
      expect(html(inv)).not.toContain(ADDRESS.slice(0, 4));
      expect(html(inv)).toContain("Show how to pay");
      expect(html(inv, 600, "en", true)).not.toContain("Show how to pay");
    }
    // Over: it is gone, and nothing to show.
    for (const inv of [make({ state: "expired", dropped: true }), gone]) {
      expect(text(inv, 0)).toContain("Do not pay to this address any more.");
      expect(text(inv, 0)).toContain(en["state.dropped"]);
      expect(html(inv, 0)).not.toContain("Show how to pay");
    }
    expect(html(make())).not.toContain("Show how to pay");
  });
  it("a test network is marked by its name", () => {
    expect(text(make({ network: "devnet" }))).toContain("This payment is on testnet, not on the main network.");
    expect(text(make({ network: "regtest" }))).toContain("regtest");
    expect(text(make())).not.toContain("not on the main network");
  });
  it("links to a wallet only with a lataris: link", () => {
    expect(html(make({ uri: "https://evil.example/" }))).not.toContain("Open in wallet");
  });
  it("puts no inline style or script in its markup", () => {
    for (const state of [...STATES, "mystery"]) {
      const h = html(make({ state }));
      expect(h, state).not.toMatch(/\sstyle=|<script|<style|\son[a-z]+=/);
    }
  });
});

describe("every state in every language", () => {
  it("renders without a raw key or leftover placeholder", () => {
    for (const l of LOCALES) {
      for (const state of [...STATES, "mystery"]) {
        const inv = make({ state, received_units: state === "underpaid" ? 50_000_000 : state === "overpaid" ? 200_000_000 : 0, network: "devnet", late: state === "mempool" });
        const h = [html(inv, 300, l), html(inv, 300, l, true), html({ ...inv, dropped: true }, 300, l), html({ ...inv, late: true, confirmations: 10 }, 0, l)].join(" ").replace(/<[^>]+>/g, " ");
        expect(h, `${l} ${state}`).not.toMatch(/\b(state|pay|shell|err|net|title|return)\.[a-z_]+\b/);
        expect(h, `${l} ${state}`).not.toMatch(/\{[a-z]+\}/);
        expect(h, `${l} ${state}`).toContain("LTR");
      }
    }
  });
});
