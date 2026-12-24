// What the page says about an invoice's state: the sentences, their tone, and which parts of the page the
// state shows. One pure function, so each state is tested on its own in every language.
import type { Invoice } from "./invoice";
import { DUST_UNITS, isPaid, mayAskForMoney, missingUnits } from "./invoice";
import type { Texts } from "./i18n/text";

export interface StateView {
  tone: "ok" | "warn" | "info" | "danger";
  kind: "done" | "pending" | "failed";
  /** The sentence that names the state. */
  headline: string;
  /** More sentences, each its own paragraph. */
  details: string[];
  /** The how-to-pay part (QR code, address, buttons) is shown: there is still something to pay. */
  showPay: boolean;
  /** It is shown only once the payer asks for it: a payment seen before has not arrived, and they should first look
   * whether they have paid. */
  askFirst: boolean;
  /** The countdown to `expires` is shown. */
  showCountdown: boolean;
  /** The link back to the shop is offered (when the shop gave one). */
  showReturn: boolean;
}

/** That a payment seen before is gone again, and to look in the wallet before paying again. */
const lost = (x: Texts) => [x.t("state.dropped"), x.t("state.dropped_check")];

/** What has arrived and what is missing, what to do about it, and whether the page still asks for it. */
function rest(inv: Invoice, over: boolean, x: Texts): { sentences: string[]; pay: boolean } {
  const missing = missingUnits(inv);
  const sums = x.t("state.underpaid_sums", { received: x.iso(x.ltr(inv.receivedUnits)), missing: x.iso(x.ltr(missing)) });
  if (over) return { sentences: [sums, x.t("state.rest_ended")], pay: false };
  if (missing < DUST_UNITS) return { sentences: [sums, x.t("state.rest_small")], pay: false };
  if (inv.dropped) return { sentences: [sums, ...lost(x)], pay: true };
  return { sentences: [sums, x.t("state.rest_pay")], pay: true };
}

/** The state while the shop's wallet service cannot see payments, for an invoice that was not paid in full when it last
 * could: what is missing may have been paid since, or its time may be over, so the page asks for nothing and says neither
 * that it waits nor that the request has expired. `null` for an invoice with nothing left to pay, which stays as it was. */
export function describeUnseen(inv: Invoice, x: Texts): StateView | null {
  if (!mayAskForMoney(inv) || missingUnits(inv) === 0n) return null;
  return { tone: "warn", kind: "pending", headline: x.t("err.retry"), details: [], showPay: false, askFirst: false, showCountdown: false, showReturn: false };
}

/** `secondsLeft`: the time left to pay against the listener's clock (0 when over). */
export function describeState(inv: Invoice, secondsLeft: number, x: Texts): StateView {
  const { t } = x;
  const over = secondsLeft <= 0;
  const confirmations = t("state.confirmations", { n: String(inv.confirmations), m: String(inv.confirmationsNeeded) });
  const late = inv.late ? [t("state.late")] : [];
  const quiet = { showPay: false, askFirst: false, showCountdown: false };
  const askFirst = inv.dropped;
  // In blocks with all the confirmations. "Paid." only when it came in time: a shop may refuse and pay back what came later.
  const paid = (more: string[]): StateView =>
    inv.late
      ? { tone: "info", kind: "done", headline: t("state.confirmed_late"), details: more, ...quiet, showReturn: true }
      : { tone: "ok", kind: "done", headline: t("state.confirmed"), details: more, ...quiet, showReturn: true };
  const expired: StateView = { tone: "danger", kind: "failed", headline: t("state.expired"), details: inv.dropped ? [t("state.dropped")] : [], ...quiet, showReturn: true };
  switch (inv.state) {
    case "mempool": {
      const seen = { tone: "info", kind: "pending", headline: t("state.mempool") } as const;
      // The whole amount is on its way: the code and the address go, so nobody pays twice.
      if (missingUnits(inv) === 0n) return { ...seen, details: late, ...quiet, showReturn: true };
      const r = rest(inv, over, x);
      return { ...seen, details: [t("state.underpaid"), ...r.sentences, ...late], showPay: r.pay, askFirst, showCountdown: r.pay, showReturn: !r.pay };
    }
    case "confirming":
      return { tone: "info", kind: "pending", headline: t("state.confirming"), details: [confirmations, ...late], ...quiet, showReturn: true };
    case "confirmed":
      return paid([]);
    case "underpaid": {
      const r = rest(inv, over, x);
      return { tone: "warn", kind: "pending", headline: t("state.underpaid"), details: [...r.sentences, ...late], showPay: r.pay, askFirst, showCountdown: r.pay, showReturn: !r.pay };
    }
    case "overpaid": {
      const more = t("state.overpaid", { received: x.iso(x.ltr(inv.receivedUnits)), amount: x.iso(x.ltr(inv.amountUnits)) });
      // "Paid." only with the confirmations the exact amount would need.
      if (isPaid(inv)) return paid([more]);
      return { tone: "info", kind: "pending", headline: t("state.confirming"), details: [confirmations, more, ...late], ...quiet, showReturn: true };
    }
    case "expired":
      return expired;
    case "unknown":
      return { tone: "warn", kind: "failed", headline: t("state.unknown"), details: [], ...quiet, showReturn: true };
    case "waiting":
      // The time is over by the listener's clock and its answer has not come yet: never ask for money then.
      if (over) return expired;
      if (inv.dropped) {
        const [headline = "", ...details] = lost(x);
        return { tone: "warn", kind: "pending", headline, details, showPay: true, askFirst, showCountdown: true, showReturn: false };
      }
      return { tone: "info", kind: "pending", headline: t("state.waiting"), details: late, showPay: true, askFirst, showCountdown: true, showReturn: false };
  }
}
