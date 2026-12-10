// An invoice's status in words (SPEC [WAL-8]). Never "final" (the confirmation meter explains why),
// and never "paid" for a payment that is not in a block yet.

import { formatNumber, type Tone } from "@ltr/ui-kit";
import type { Invoice } from "./api";
import { t } from "./i18n/t";

function plural(n: number, one: string, many: string) {
  return `${formatNumber(n)} ${n === 1 ? one : many}`;
}

/** The status in words. A late payment keeps its amount state: "Underpaid, after it expired". */
export function statusText(i: Pick<Invoice, "status" | "confirmations" | "late">): { tone: Tone; text: string } {
  const confirmations = plural(i.confirmations, t("invoice.confirmation"), t("invoice.confirmations"));
  switch (i.status) {
    case "unpaid":
      return { tone: "info", text: t("invoice.waiting_for_payment") };
    case "pending":
      return {
        tone: "warn",
        text: i.late ? t("invoice.payment_seen_after_it_expired_not") : t("invoice.payment_seen_not_in_a_block"),
      };
    case "paid":
      return {
        tone: i.late ? "warn" : "ok",
        text: i.late
          ? t("invoice.paid_after_it_expired_confirmations", { confirmations })
          : t("invoice.paid_confirmations", { confirmations }),
      };
    case "underpaid":
      return {
        tone: "warn",
        text: i.late
          ? t("invoice.underpaid_after_it_expired_confirmations", { confirmations })
          : t("invoice.underpaid_confirmations", { confirmations }),
      };
    case "overpaid":
      return {
        tone: i.late ? "warn" : "ok",
        text: i.late
          ? t("invoice.overpaid_after_it_expired_confirmations", { confirmations })
          : t("invoice.overpaid_confirmations", { confirmations }),
      };
    case "expired":
      return { tone: "muted", text: t("invoice.expired_unpaid") };
  }
}
