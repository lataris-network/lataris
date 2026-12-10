import { Panel } from "@ltr/ui-kit";
import { Link } from "react-router";
import { usePageTitle } from "../layout";
import { t } from "../i18n/t";

/** No wallet yet: two box doors side by side, the new one with the key tag (create), the one you
 * already hold with a plate (restore). */
export function WelcomePage() {
  usePageTitle(t("welcome.welcome"));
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
    </div>
  );
}
