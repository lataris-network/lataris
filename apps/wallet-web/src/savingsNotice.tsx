// What a signer should know before it signs a payment to one of this wallet's own savings keys while savings
// outputs are not, or are not known to be, protected (docs/WALLET.md, `decodepslt`'s `notice_items`): the one place
// with its words, for every screen that shows a decoded payment above the button that signs it. No refusal: the
// payment may be signed. A wallet service that sends no `notice_items` shows nothing.
import type { Decoded } from "./api";
import { formatNumber } from "@ltr/ui-kit";
import { t } from "./i18n/t";

/** One sentence for each notice of `d`, in the service's order; outputs are numbered from 1, as on the screens. */
export function savingsNoticeTexts(d: Decoded): string[] {
  return (d.notice_items ?? [])
    .filter((item) => item.kind === "savings_not_active")
    .map(({ output, from, known }) => {
      const n = output + 1;
      if (from === null) return known ? t("signer.savings_open_later", { n }) : t("signer.savings_open_unchecked_later", { n });
      const height = formatNumber(from);
      return known ? t("signer.savings_open", { n, height }) : t("signer.savings_open_unchecked", { n, height });
    });
}

export function SavingsNotices({ decoded }: { decoded: Decoded }) {
  return savingsNoticeTexts(decoded).map((text) => (
    <p key={text} className="notice notice-warn" role="alert">
      {text}
    </p>
  ));
}
