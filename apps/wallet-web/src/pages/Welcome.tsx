import { Panel } from "@ltr/ui-kit";
import { Link } from "react-router";
import { can } from "../backend";
import { usePageTitle } from "../layout";
import { inAndroidApp } from "../network";
import { keysPending, pendingUnchecked } from "../shared";
import { PHONE_SIGNER_OFFERED, signerBridge } from "../signer";
import { useWalletInfo } from "../wallet";
import { DiscardKeys } from "./SharedParts";
import { t } from "../i18n/t";

/** No wallet yet: two box doors side by side, the new one with the key tag (create), the one you
 * already hold with a plate (restore). Below them, in the Android app, the offline signer's door; on a computer,
 * the door to a watch-only wallet of an offline phone (docs/SIGNER.md, "A phone as offline signer"). */
export function WelcomePage() {
  usePageTitle(t("welcome.welcome"));
  const signer = signerBridge() !== null;
  const info = useWalletInfo().data;
  // A shared wallet is made on a computer's wallet service (the desktop app, a local walletd), never in the browser or
  // as an offline phone's keys; this device's own keys may already wait for it (a restart in the middle).
  const sharedOffered = can("multisig") && !signer && !inAndroidApp();
  if (sharedOffered && keysPending(info)) return <KeysWait unchecked={pendingUnchecked(info)} />;
  const watch = PHONE_SIGNER_OFFERED && !signer && !inAndroidApp() && can("watchonly");
  return (
    <div className="stack welcome">
      <div className="page-head">
        <h1>{t("welcome.set_up_your_wallet")}</h1>
        <p className="lede">{t("welcome.there_is_no_wallet_in_this")}</p>
      </div>
      <div className="welcome-doors">
        <Panel className="welcome-door">
          <section aria-labelledby="welcome-create">
            <h2 id="welcome-create">{t("welcome.create_a_new_wallet")}</h2>
            <p>{t("welcome.you_get_24_recovery_words_write")}</p>
            <div className="actions">
              <Link className="button key-tag" to="/create">
                {t("welcome.create_a_wallet")}
              </Link>
            </div>
          </section>
        </Panel>
        <Panel className="welcome-door">
          <section aria-labelledby="welcome-restore">
            <h2 id="welcome-restore">{t("welcome.restore_a_wallet")}</h2>
            <p>{t("welcome.use_the_24_recovery_words_of")}</p>
            <div className="actions">
              <Link className="button button-secondary" to="/restore">
                {t("welcome.restore_from_recovery_words")}
              </Link>
            </div>
          </section>
        </Panel>
      </div>
      {sharedOffered && (
        <Panel className="welcome-door">
          <section aria-labelledby="welcome-shared">
            <h2 id="welcome-shared">{t("shared.create_a_shared_wallet")}</h2>
            <p>{t("shared.welcome_door")}</p>
            <div className="actions">
              <Link className="button button-secondary" to="/shared/create">
                {t("shared.create_a_shared_wallet")}
              </Link>
              <Link className="button button-quiet" to="/shared/restore">
                {t("shared.restore_a_shared_wallet")}
              </Link>
            </div>
          </section>
        </Panel>
      )}
      {signer && (
        <Panel className="welcome-door">
          <section aria-labelledby="welcome-signer">
            <h2 id="welcome-signer">{t("signer.keep_this_phone_offline")}</h2>
            <p>{t("signer.welcome_door")}</p>
            <div className="actions">
              <Link className="button button-quiet" to="/signer/setup">
                {t("signer.make_this_phone_an_offline_signer")}
              </Link>
            </div>
          </section>
        </Panel>
      )}
      {watch && (
        <Panel className="welcome-door">
          <section aria-labelledby="welcome-watch">
            <h2 id="welcome-watch">{t("watchonly.watch_an_offline_phone")}</h2>
            <p>{t("watchonly.welcome_door")}</p>
            <div className="actions">
              <Link className="button button-quiet" to="/watch-only">
                {t("watchonly.read_the_phone_s_export")}
              </Link>
            </div>
          </section>
        </Panel>
      )}
    </div>
  );
}

/**
 * This device's keys wait for their shared wallet: the start page then offers only what goes on from them (the words
 * first, while they were never checked) and a way to start over. Another wallet is made here only after that.
 */
function KeysWait({ unchecked }: { unchecked: boolean }) {
  return (
    <div className="stack welcome">
      <div className="page-head">
        <h1>{t("welcome.set_up_your_wallet")}</h1>
      </div>
      <Panel className="welcome-door">
        <section aria-labelledby="welcome-shared" className="stack-s">
          <h2 id="welcome-shared">{t("shared.continue_creating")}</h2>
          <p>{t("shared.welcome_door_pending")}</p>
          {unchecked && <p className="notice notice-warn">{t("shared.words_wait")}</p>}
          <div className="actions">
            <Link className="button key-tag" to="/shared/create">
              {t("create.continue")}
            </Link>
            {!unchecked && (
              <Link className="button button-quiet" to="/shared/key-file">
                {t("shared.save_your_key_file_again")}
              </Link>
            )}
          </div>
          <DiscardKeys />
        </section>
      </Panel>
    </div>
  );
}
