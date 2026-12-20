import { Panel } from "@ltr/ui-kit";
import { Link } from "react-router";
import { can } from "../backend";
import { usePageTitle } from "../layout";
import { inAndroidApp } from "../network";
import { PHONE_SIGNER_OFFERED, signerBridge } from "../signer";
import { t } from "../i18n/t";

/** No wallet yet: two box doors side by side, the new one with the key tag (create), the one you
 * already hold with a plate (restore). Below them, in the Android app, the offline signer's door; on a computer,
 * the door to a watch-only wallet of an offline phone (docs/SIGNER.md, "A phone as offline signer"). */
export function WelcomePage() {
  usePageTitle(t("welcome.welcome"));
  const signer = signerBridge() !== null;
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
