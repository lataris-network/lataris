// The browser may delete this wallet's data (storage not persisted): the one thing to know before the
// first receive address, and the way out, a copy of the sealed wallet file. Shown after a create (before
// the overview) and before Receive while the notice is unanswered.

import { Status, useAnnounce } from "@ltr/ui-kit";
import { useState } from "react";
import { t } from "../../i18n/t";
import { useBrowserTitle, useFocusHeading, vaultErrorText } from "../BrowserLayout";
import { useVault } from "../vault";

/** The file name of a saved wallet file. */
const FILE_NAME = "lataris-wallet.ltw";

/** Save `blob` as the wallet file: an object URL and a click on a download link, then the URL is revoked. */
export function saveWalletFile(blob: Blob): void {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = FILE_NAME;
  link.rel = "noopener";
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
  // After the click has started the download.
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function KeepData({ onDone }: { onDone: () => void }) {
  useBrowserTitle(t("keepdata.keep_a_copy_of_your_wallet"));
  const vault = useVault();
  const announce = useAnnounce();
  const heading = useFocusHeading();
  const [saved, setSaved] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const download = async () => {
    setBusy(true);
    setError(null);
    try {
      saveWalletFile(await vault.exportFile());
      setSaved(true);
      announce(t("keepdata.wallet_file_saved"));
      await vault.ackKeepDataNotice();
    } catch (e) {
      setError(vaultErrorText(e));
    } finally {
      setBusy(false);
    }
  };
  const carryOn = async () => {
    try {
      await vault.ackKeepDataNotice();
    } finally {
      onDone();
    }
  };

  return (
    <div className="stack keep-data">
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("keepdata.keep_a_copy_of_your_wallet")}
        </h1>
      </div>
      <div className="flow">
        <section className="panel flow-plate stack-s" aria-label={t("keepdata.keep_a_copy_of_your_wallet")}>
          <p className="lead-in">{t("keepdata.this_browser_may_delete_this_wallets")}</p>
          <p className="hint">{t("keepdata.a_wallet_file_can_be_guessed_at")}</p>
          {saved && (
            <p role="status">
              <Status kind="done">{t("keepdata.wallet_file_saved")}</Status>
            </p>
          )}
          {error && (
            <p className="field-error" role="alert">
              {error}
            </p>
          )}
          <div className="actions">
            <button type="button" className="key-tag" disabled={busy} onClick={() => void download()}>
              {t("keepdata.download_wallet_file")}
            </button>
            <button type="button" className="button-secondary" onClick={() => void carryOn()}>
              {t("keepdata.continue")}
            </button>
          </div>
        </section>
      </div>
    </div>
  );
}
