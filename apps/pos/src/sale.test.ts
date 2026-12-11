import type { Invoice } from "@ltr/sdk";
import { describe, expect, it } from "vitest";
import { textsFor } from "./i18n/text";
import { countdown, inBlocks, viewLost, viewSale } from "./sale";

const en = textsFor("en");

const base: Invoice = {
  id: 3,
  address: "rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz",
  uri: "lataris:rlt1pqurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qurswpc8qursd4f7fz?amount=2",
  amount: 200_000_000n,
  label: null,
  message: null,
  created: 1_000,
  expires: 1_900,
  status: "unpaid",
  late: false,
  confirmations: 0,
  received: 0n,
  unconfirmed: 0n,
  txids: [],
};
const sale = (over: Partial<Invoice>, network: "main" | "regtest" = "main") => viewSale({ ...base, ...over }, network, en);

describe("what the till shows", () => {
  it("shows the code only while waiting", () => {
    expect(sale({}).showQr).toBe(true);
    expect(sale({}).status).toBe("Waiting for payment");
    expect(sale({ status: "pending", received: 200_000_000n, unconfirmed: 200_000_000n }).showQr).toBe(false);
  });

  it("never calls a payment that is not in a block paid", () => {
    const v = sale({ status: "pending", received: 200_000_000n, unconfirmed: 200_000_000n });
    expect(v.status).toBe("Payment seen, not in a block yet");
    expect(v.receipt).toBe(false);
    expect(v.meter).toBeNull();
    expect(v.advice).toMatch(/not paid yet/);
  });

  it("calls it paid with its confirmations and the meter, never final", () => {
    const v = sale({ status: "paid", confirmations: 1, received: 200_000_000n });
    expect(v.status).toBe("Paid · 1 confirmation");
    expect(v.receipt).toBe(true);
    expect(v.meter?.stage).toBe("small");
    expect(v.advice).toBe("Safe for small payments. Everyday amounts after 9 confirmations more, about 9 min.");
    for (const n of [1, 10, 60, 500]) {
      expect(sale({ status: "paid", confirmations: n, received: 200_000_000n }).advice.toLowerCase()).not.toMatch(/\bfinal\b/);
    }
    expect(sale({ status: "paid", confirmations: 60, received: 200_000_000n }).pollMs).toBeNull();
  });

  it("asks for the rest of an underpayment when it can", () => {
    const v = sale({ status: "underpaid", confirmations: 1, received: 150_000_000n });
    expect(v.status).toBe("Underpaid · 1 confirmation");
    expect(v.rest).toBe(50_000_000n);
    expect(v.receipt).toBe(false);
    expect(v.advice).toContain("0.5 LTR short");
    const dust = sale({ status: "underpaid", confirmations: 1, received: 199_999_000n });
    expect(dust.rest).toBeNull();
    expect(dust.advice).toMatch(/less than a payment request can ask for/);
  });

  it("says how much was overpaid", () => {
    const v = sale({ status: "overpaid", confirmations: 2, received: 250_000_000n });
    expect(v.receipt).toBe(true);
    expect(v.advice).toContain("0.5 LTR more than asked");
  });

  it("counts only payments in blocks towards the overpayment, never one still in the mempool", () => {
    // Asked 1 LTR; 1.2 LTR in a block, then another 1.2 LTR only in the mempool (it may never confirm).
    const inv = { status: "overpaid" as const, amount: 100_000_000n, confirmations: 1, received: 240_000_000n, unconfirmed: 120_000_000n };
    const v = sale(inv);
    expect(inBlocks({ ...base, ...inv })).toBe(120_000_000n);
    expect(v.advice).toContain("0.2 LTR more than asked");
    expect(v.advice).not.toContain("1.4 LTR");
    expect(v.advice).toContain("A further 1.2 LTR has been seen, not in a block yet");
    // Paid exactly in blocks, with more only seen: not called overpaid, and the extra is not counted.
    const paid = sale({ status: "paid", amount: 100_000_000n, confirmations: 1, received: 150_000_000n, unconfirmed: 50_000_000n });
    expect(paid.advice).not.toMatch(/more than asked/);
    expect(paid.advice).toContain("A further 0.5 LTR has been seen, not in a block yet");
    // Nothing only seen: no such sentence.
    expect(sale({ status: "overpaid", confirmations: 2, received: 250_000_000n }).advice).not.toMatch(/further/);
  });

  it("stops and sends the cashier to the wallet when it can no longer follow the invoice", () => {
    const v = viewLost({ id: 7 }, en);
    expect([v.showQr, v.pollMs, v.chargeAgain, v.receipt, v.rest]).toEqual([false, null, false, false, null]);
    expect(v.status).toBe("No longer followed");
    expect(v.advice).toMatch(/may have paid/);
    expect(v.advice).toContain("Check payment request #7 in the wallet before charging again");
    expect(v.qrNote).toMatch(/hidden/);
  });

  it("says when it expired, and when a payment came late", () => {
    const v = sale({ status: "expired" });
    expect(v.status).toBe("Expired unpaid");
    expect(v.qrNote).toBe("The code is hidden so nobody pays an expired request.");
    expect(v.chargeAgain).toBe(true);
    expect(sale({ status: "paid", late: true, confirmations: 1, received: 200_000_000n }).status).toBe(
      "Paid, after it expired · 1 confirmation",
    );
  });

  it("keeps watching an expired invoice, since the wallet still takes a late payment", () => {
    // ltr-walletd's invoice_status (crates/ltr-wallet/src/payreq.rs) turns `expired` into
    // `pending`, then `paid` with `late`, once a payment arrives: the till must see that.
    const expired = sale({ status: "expired" });
    expect(expired.pollMs).not.toBeNull();
    expect(expired.advice).toMatch(/keeps checking/);
    const late = sale({ status: "pending", late: true, received: 200_000_000n, unconfirmed: 200_000_000n });
    expect(late.status).toBe("Payment seen after it expired, not in a block yet");
    expect(late.chargeAgain).toBe(false);
    expect(late.pollMs).not.toBeNull();
    // Only an expired invoice with nothing paid offers "Charge again".
    for (const status of ["unpaid", "pending", "underpaid", "paid", "overpaid"] as const) {
      expect(sale({ status, confirmations: 1, received: 200_000_000n }).chargeAgain).toBe(false);
    }
  });

  it("never says received or paid in place of the code before the payment is in a block", () => {
    for (const received of [200_000_000n, 50_000_000n]) {
      const v = sale({ status: "pending", received, unconfirmed: received });
      expect(v.showQr).toBe(false);
      expect(v.qrNote).not.toMatch(/received|paid/i);
      // The status beside it says "not in a block yet"; the note says why the code is gone.
      expect(v.status).toMatch(/not in a block yet/);
      expect(v.qrNote).toBe("The code is hidden so nobody pays twice.");
    }
    expect(sale({ status: "underpaid", confirmations: 1, received: 150_000_000n }).qrNote).not.toMatch(/payment received/i);
    expect(sale({ status: "paid", confirmations: 1, received: 200_000_000n }).qrNote).toMatch(/^Payment received/);
  });

  it("counts down to the expiry", () => {
    expect(countdown(1_900, 1_055)).toBe("14:05");
    expect(countdown(1_900, 2_000)).toBe("0:00");
  });
});
