import { Hash, Icon, VisuallyHidden } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { wallet } from "../api";
import { faucetLink, faucetOffered } from "../faucet";
import { inAndroidApp } from "../network";
import { useSession } from "../session";
import { t } from "../i18n/t";

/**
 * "Get test coins": on the test network only, a link to its faucet with this wallet's receive address
 * filled in. Test coins have no value; nothing is shown on the main network, or where the wallet has no
 * address to give yet.
 *
 * In the Android app it is not a link: the window is the app's only one and the app refuses to leave its own
 * pages (apps/mobile/src-tauri/src/lib.rs, `page_may_load`), and the app has no way to open the phone's browser. A
 * link would replace the wallet with a page that cannot load, so the address is shown as text to select or copy
 * (the kit's copy button), to paste into the phone's browser.
 */
export function GetTestCoins() {
  const { state } = useSession();
  const network = state.status === "ready" ? state.network : "";
  const offered = faucetOffered(network);
  const address = useQuery({ queryKey: ["addresses", "current"], queryFn: () => wallet.receiveAddress(), enabled: offered });
  if (!offered || !address.data) return null;
  if (inAndroidApp()) {
    return (
      <div className="faucet-text">
        <span>{t("faucet.get_test_coins")}</span>
        <Hash value={faucetLink(address.data)} full copy />
      </div>
    );
  }
  return (
    <a className="button button-secondary" href={faucetLink(address.data)} target="_blank" rel="noopener" referrerPolicy="no-referrer">
      <Icon name="external" size={18} />
      {t("faucet.get_test_coins")}
      <VisuallyHidden>{t("faucet.opens_in_a_new_tab")}</VisuallyHidden>
    </a>
  );
}
