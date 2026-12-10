// What the till shows for an invoice: the status in the wallet's own words, what to do next, and
// whether a receipt can be printed. A payment is only called paid once it is in a block, and then
// with its confirmations and the confirmation meter (ADR 0011); nothing is ever "final".

import {
  confirmationMeter,
  DUST_LIMIT,
  type Invoice,
  invoiceStatusText,
  isSettled,
  type Meter,
  type Network,
  type StatusTone,
} from "@ltr/sdk";
// Amounts in the cashier's sentences are grouped by the kit (`1 234.5`), never by hand.
import { formatCoins } from "@ltr/ui-kit";

export interface SaleView {
  tone: StatusTone;
  /** The status, e.g. "Paid · 1 confirmation". */
  status: string;
  /** One or two sentences for the cashier. */
  advice: string;
  /** The meter, once payments in blocks make up the amount. */
  meter: Meter | null;
  /** Show the QR code: nothing in a block yet, and still waiting. */
  showQr: boolean;
  /**
   * What stands in place of the QR code when it is hidden. Only "received" once the payment is in a
   * block and makes up the amount: a payment only seen in the mempool is never called received.
   */
  qrNote: string;
  /** A receipt can be printed. */
  receipt: boolean;
  /** For underpaid: what is still missing, when it can be asked for (at least the dust limit). */
  rest: bigint | null;
  /** The polling interval in milliseconds, or null to stop. */
  pollMs: number | null;
  /**
   * "Charge again" may be offered: the invoice expired with nothing paid to it. An expired invoice
   * is still watched, because the wallet turns it into `pending` (then `paid`, with `late`) when a
   * payment arrives after the expiry; the till re-reads it before charging again.
   */
  chargeAgain: boolean;
}

const HIDDEN = "The code is hidden so nobody pays twice.";

/**
 * What has been paid to the invoice in blocks. The wallet's `received` also counts payments only
 * seen in the mempool (`unconfirmed`), which can still be replaced or double-spent: never count
 * those towards a refund or a receipt.
 */
export function inBlocks(invoice: Pick<Invoice, "received" | "unconfirmed">): bigint {
  return invoice.received - invoice.unconfirmed;
}

/** The till's view of `invoice` on `network`. */
export function viewSale(invoice: Invoice, network: Network): SaleView {
  const { tone, text } = invoiceStatusText(invoice);
  const base = {
    tone,
    status: text,
    meter: null,
    showQr: false,
    qrNote: "",
    receipt: false,
    rest: null,
    pollMs: 2_000,
    chargeAgain: false,
  };
  switch (invoice.status) {
    case "unpaid":
      return { ...base, showQr: true, advice: "Ask the customer to scan the code with a Lataris wallet." };
    case "pending":
      return {
        ...base,
        // The status already says "Payment seen, not in a block yet": the note and the advice do not
        // say it again: each thing is said once.
        qrNote: "The code is hidden so nobody pays twice.",
        advice:
          invoice.received >= invoice.amount
            ? "It is not paid yet and could still be replaced. Wait for the first confirmation."
            : `${formatCoins(invoice.received)} of ${formatCoins(invoice.amount)} LTR seen so far, not all in a block yet.`,
      };
    case "underpaid": {
      const missing = invoice.amount - invoice.received;
      return {
        ...base,
        rest: missing >= DUST_LIMIT ? missing : null,
        pollMs: 5_000,
        qrNote: `Less than the amount has arrived. ${HIDDEN}`,
        advice:
          missing >= DUST_LIMIT
            ? `${formatCoins(missing)} LTR short. Received ${formatCoins(invoice.received)} of ${formatCoins(invoice.amount)} LTR. Ask for the rest with a new payment request, or settle it another way.`
            : `${formatCoins(missing)} LTR short. Received ${formatCoins(invoice.received)} of ${formatCoins(invoice.amount)} LTR. That is less than a payment request can ask for, so settle it another way.`,
      };
    }
    case "paid":
    case "overpaid": {
      const meter = confirmationMeter(network, invoice.confirmations);
      // Only payments in blocks: the wallet decides paid or overpaid by them alone, and a payment
      // in the mempool may still be replaced, so it is never handed back as change.
      const extra = inBlocks(invoice) - invoice.amount;
      const over = invoice.status === "overpaid" && extra > 0n
        ? ` The customer paid ${formatCoins(extra)} LTR more than asked. Settle the difference outside this app.`
        : "";
      const seen = invoice.unconfirmed > 0n
        ? ` A further ${formatCoins(invoice.unconfirmed)} LTR has been seen, not in a block yet. Do not count it until it is.`
        : "";
      return {
        ...base,
        meter,
        qrNote: `Payment received. ${HIDDEN}`,
        receipt: isSettled(invoice),
        pollMs: meter.stage === "large" ? null : 5_000,
        advice: `${meter.summary}${over}${seen}`,
      };
    }
    case "expired":
      // Still polled, more slowly: a payment sent just before the expiry can arrive just after it.
      return {
        ...base,
        qrNote: "The code is hidden so nobody pays an expired request.",
        pollMs: 5_000,
        chargeAgain: invoice.received === 0n,
        advice: "Nothing was paid. This screen keeps checking and will show a late payment.",
      };
  }
}

/**
 * The till's view when it can no longer follow `invoice`: the POS server forgot it (it restarted:
 * it follows only the invoices it made since it started) or the wallet does not know it. Whatever
 * was last shown may be stale, and the customer may have paid since, so: no code, no polling, no
 * "Charge again", and the cashier is sent to the wallet.
 */
export function viewLost(invoice: Pick<Invoice, "id">): SaleView {
  return {
    tone: "warn",
    status: "No longer followed",
    advice: lostAdvice(invoice.id),
    meter: null,
    showQr: false,
    qrNote: "The code is hidden. This point of sale can no longer see payments to it.",
    receipt: false,
    rest: null,
    pollMs: null,
    chargeAgain: false,
  };
}

/** What to tell the cashier about invoice `id` when the till can no longer follow it. */
export function lostAdvice(id: number): string {
  return (
    `This point of sale can no longer follow payment request #${id}. Its server may have restarted. ` +
    `The customer may have paid. Check payment request #${id} in the wallet before charging again.`
  );
}

/** `"14:05"` for 845 seconds; `"0:00"` once past. */
export function countdown(expires: number, nowSeconds: number): string {
  const left = Math.max(0, expires - Math.floor(nowSeconds));
  const m = Math.floor(left / 60);
  const s = left % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}
