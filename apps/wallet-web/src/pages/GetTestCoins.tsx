import { Icon, VisuallyHidden } from "@ltr/ui-kit";
import { useQuery } from "@tanstack/react-query";
import { wallet } from "../api";
import { faucetLink, faucetOffered } from "../faucet";
import { useSession } from "../session";
import { t } from "../i18n/t";

/**
 * "Get test coins": on the test network only, a link to its faucet with this wallet's receive address
 * filled in. Test coins have no value; nothing is shown on the main network, or where the wallet has no
 * address to give yet.
 */
export function GetTestCoins() {
  const { state } = useSession();
  const network = state.status === "ready" ? state.network : "";
  const offered = faucetOffered(network);
  const address = useQuery({ queryKey: ["addresses", "current"], queryFn: () => wallet.receiveAddress(), enabled: offered });
  if (!offered || !address.data) return null;
  return (
    <a className="button button-secondary" href={faucetLink(address.data)} target="_blank" rel="noopener" referrerPolicy="no-referrer">
      <Icon name="external" size={18} />
      {t("faucet.get_test_coins")}
      <VisuallyHidden>{t("faucet.opens_in_a_new_tab")}</VisuallyHidden>
    </a>
  );
}
