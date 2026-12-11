// What the till shows for an invoice: the status in the wallet's own words, what to do next, and
// whether a receipt can be printed. A payment is only called paid once it is in a block, and then
// with its confirmations and the confirmation meter (ADR 0011); nothing is ever "final".

import { confirmationMeter, DUST_LIMIT, type Invoice, isSettled, type Meter, type Network, type StatusTone } from "@ltr/sdk";
import { meterSummary, type Texts } from "./i18n/text";

export interface SaleView {
  tone: StatusTone;
  /** The status, e.g. "Paid · 1 confirmation". */
  status: string;
  /** The status split for the result line: the state ("Paid") and what qualifies it ("1 confirmation"). */
  parts: { head: string; rest: string };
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

/**
 * What has been paid to the invoice in blocks. The wallet's `received` also counts payments only
 * seen in the mempool (`unconfirmed`), which can still be replaced or double-spent: never count
 * those towards a refund or a receipt.
 */
export function inBlocks(invoice: Pick<Invoice, "received" | "unconfirmed">): bigint {
  return invoice.received - invoice.unconfirmed;
}

/** The status in words, from the catalogue: the state, and what qualifies it (its confirmations). */
function statusOf(x: Texts, invoice: Pick<Invoice, "status" | "confirmations" | "late">): { tone: StatusTone; head: string; rest: string } {
  const { t } = x;
  const late = invoice.late;
  const confirmations = x.confirmations(invoice.confirmations);
  switch (invoice.status) {
    case "unpaid":
      return { tone: "info", head: t("status.waiting"), rest: "" };
    case "pending":
      return { tone: "warn", head: late ? t("status.seen_late") : t("status.seen"), rest: "" };
    case "paid":
      return { tone: late ? "warn" : "ok", head: late ? t("status.paid_late") : t("status.paid"), rest: confirmations };
    case "underpaid":
      return { tone: "warn", head: late ? t("status.underpaid_late") : t("status.underpaid"), rest: confirmations };
    case "overpaid":
      return { tone: late ? "warn" : "ok", head: late ? t("status.overpaid_late") : t("status.overpaid"), rest: confirmations };
    case "expired":
      return { tone: "muted", head: t("status.expired"), rest: "" };
  }
}

const joinStatus = (head: string, rest: string) => (rest === "" ? head : `${head} · ${rest}`);

/** The till's view of `invoice` on `network`, in the language of `x`. */
export function viewSale(invoice: Invoice, network: Network, x: Texts): SaleView {
  const { t } = x;
  const { tone, head, rest: qualifier } = statusOf(x, invoice);
  const base = {
    tone,
    status: joinStatus(head, qualifier),
    parts: { head, rest: qualifier },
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
      return { ...base, showQr: true, advice: t("advice.unpaid") };
    case "pending":
      return {
        ...base,
        // The status already says "Payment seen, not in a block yet": the note and the advice do not
        // say it again: each thing is said once.
        qrNote: t("qr.hidden_seen"),
        advice:
          invoice.received >= invoice.amount
            ? t("advice.seen_full")
            : t("advice.seen_part", { received: x.coins(invoice.received), amount: x.coins(invoice.amount) }),
      };
    case "underpaid": {
      const missing = invoice.amount - invoice.received;
      const vars = { missing: x.coins(missing), received: x.coins(invoice.received), amount: x.coins(invoice.amount) };
      return {
        ...base,
        rest: missing >= DUST_LIMIT ? missing : null,
        pollMs: 5_000,
        qrNote: t("qr.hidden_underpaid"),
        advice: missing >= DUST_LIMIT ? t("advice.underpaid_rest", vars) : t("advice.underpaid_dust", vars),
      };
    }
    case "paid":
    case "overpaid": {
      const meter = confirmationMeter(network, invoice.confirmations);
      // Only payments in blocks: the wallet decides paid or overpaid by them alone, and a payment
      // in the mempool may still be replaced, so it is never handed back as change.
      const extra = inBlocks(invoice) - invoice.amount;
      const over = invoice.status === "overpaid" && extra > 0n ? t("advice.overpaid", { extra: x.coins(extra) }) : null;
      const seen = invoice.unconfirmed > 0n ? t("advice.unconfirmed_extra", { unconfirmed: x.coins(invoice.unconfirmed) }) : null;
      return {
        ...base,
        meter,
        qrNote: t("qr.hidden_paid"),
        receipt: isSettled(invoice),
        pollMs: meter.stage === "large" ? null : 5_000,
        advice: x.sentences(meterSummary(x, meter, invoice.confirmations, network), over, seen),
      };
    }
    case "expired":
      // Still polled, more slowly: a payment sent just before the expiry can arrive just after it.
      return {
        ...base,
        qrNote: t("qr.hidden_expired"),
        pollMs: 5_000,
        chargeAgain: invoice.received === 0n,
        advice: t("advice.expired"),
      };
  }
}

/**
 * The till's view when it can no longer follow `invoice`: the POS server forgot it (it restarted:
 * it follows only the invoices it made since it started) or the wallet does not know it. Whatever
 * was last shown may be stale, and the customer may have paid since, so: no code, no polling, no
 * "Charge again", and the cashier is sent to the wallet.
 */
export function viewLost(invoice: Pick<Invoice, "id">, x: Texts): SaleView {
  const head = x.t("status.lost");
  return {
    tone: "warn",
    status: head,
    parts: { head, rest: "" },
    advice: lostAdvice(invoice.id, x),
    meter: null,
    showQr: false,
    qrNote: x.t("qr.hidden_lost"),
    receipt: false,
    rest: null,
    pollMs: null,
    chargeAgain: false,
  };
}

/** What to tell the cashier about invoice `id` when the till can no longer follow it. */
export function lostAdvice(id: number, x: Texts): string {
  return x.t("advice.lost", { id });
}

/** `"14:05"` for 845 seconds; `"0:00"` once past. */
export function countdown(expires: number, nowSeconds: number): string {
  const left = Math.max(0, expires - Math.floor(nowSeconds));
  const m = Math.floor(left / 60);
  const s = left % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}
