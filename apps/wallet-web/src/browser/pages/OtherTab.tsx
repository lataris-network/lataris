// The wallet is open in another tab of this browser: one tab holds it at a time.

import { t } from "../../i18n/t";
import { useBrowserTitle, useFocusHeading } from "../BrowserLayout";
import { useVault } from "../vault";

export function OtherTab() {
  useBrowserTitle(t("othertab.this_wallet_is_open_in_another_tab"));
  const vault = useVault();
  const heading = useFocusHeading();
  return (
    <div className="stack other-tab">
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("othertab.this_wallet_is_open_in_another_tab")}
        </h1>
      </div>
      <p className="lede">{t("othertab.using_it_here_closes_it_in")}</p>
      <div className="actions">
        <button type="button" className="key-tag" onClick={() => vault.useHere()}>
          {t("othertab.use_it_here")}
        </button>
      </div>
    </div>
  );
}
