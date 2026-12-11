import { Card, VisuallyHidden } from "@ltr/ui-kit";
import { Link } from "react-router";
import { DOWNLOAD_URL, isBrowserBuild, useSwapInfo } from "./SwapApi";
import { t } from "../i18n/t";

/**
 * Swaps, on a dashboard. The browser wallet runs none: its card sends people to the app that does (the
 * download page, in a new tab). The wallet service's pages (the desktop app) show the card only where
 * swaps run here, and it opens the swap screen.
 */
export function SwapCard() {
  if (isBrowserBuild()) {
    return (
      <Card title={t("dashboard.swap")} id="swap-h">
        <p className="swap-line">{t("dashboard.swaps_run_in_the_lataris_desktop_app")}</p>
        <p className="swap-action">
          <a className="button button-secondary" href={DOWNLOAD_URL} target="_blank" rel="noopener">
            {t("dashboard.get_the_desktop_app")}
            <VisuallyHidden>{t("dashboard.opens_in_a_new_tab")}</VisuallyHidden>
          </a>
        </p>
      </Card>
    );
  }
  return <ServiceSwapCard />;
}

/** The card where a wallet service answers: shown only when it runs swaps. */
function ServiceSwapCard() {
  const info = useSwapInfo();
  if (info.data?.available !== true) return null;
  return (
    <Card title={t("swap.swap")} id="swap-h">
      <p className="swap-line">{t("swap.swap_ltr_with_bitcoin_directly_with_a_maker")}</p>
      <p className="swap-action">
        <Link className="button button-secondary" to="/swap">
          {t("swap.new_swap")}
        </Link>
      </p>
    </Card>
  );
}
