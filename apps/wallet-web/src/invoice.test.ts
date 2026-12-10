import { describe, expect, it } from "vitest";
import { formatNumber } from "@ltr/ui-kit";
import { statusText } from "./invoice";

describe("invoice status in words (SPEC [WAL-8])", () => {
  it("never calls a late dust payment paid", () => {
    // Review finding: a late payment was "Paid after it expired" whatever its amount, even
    // while not in a block.
    expect(statusText({ status: "pending", late: true, confirmations: 0 }).text).toBe(
      "Payment seen after it expired, not in a block yet",
    );
    expect(statusText({ status: "underpaid", late: true, confirmations: 1 })).toEqual({
      tone: "warn",
      text: "Underpaid, after it expired · 1 confirmation",
    });
    expect(statusText({ status: "paid", late: true, confirmations: 3 })).toEqual({
      tone: "warn",
      text: "Paid, after it expired · 3 confirmations",
    });
  });

  it("on time", () => {
    expect(statusText({ status: "paid", late: false, confirmations: 1 })).toEqual({ tone: "ok", text: "Paid · 1 confirmation" });
    expect(statusText({ status: "pending", late: false, confirmations: 0 }).text).toBe("Payment seen, not in a block yet");
    expect(statusText({ status: "overpaid", late: false, confirmations: 1_000 }).text).toBe(`Overpaid · ${formatNumber(1_000)} confirmations`);
    expect(statusText({ status: "expired", late: false, confirmations: 0 }).text).toBe("Expired unpaid");
  });
});
