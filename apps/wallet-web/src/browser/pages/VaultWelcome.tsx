// No wallet in this browser: three box doors (wallet-welcome comp). The new one is the widest, with the
// key tag and the three numbered steps that come next; restore and "Open a wallet file" are plates.

import { Link } from "react-router";
import { t } from "../../i18n/t";
import { useBrowserTitle } from "../BrowserLayout";

export function VaultWelcome() {
  useBrowserTitle(t("vaultwelcome.welcome"));
  return (
    <div className="stack welcome">
      <div className="page-head welcome-head">
        <h1>{t("vaultwelcome.set_up_your_wallet")}</h1>
        <p className="lede">{t("vaultwelcome.a_lataris_wallet_made_in_this")}</p>
      </div>
      <div className="welcome-doors welcome-doors-web">
        <section className="panel welcome-door door-new" aria-labelledby="w-create">
          <h2 id="w-create">{t("vaultwelcome.create_a_new_wallet")}</h2>
          <p>{t("vaultwelcome.you_get_24_recovery_words_write")}</p>
          <ol className="preview-steps" aria-label={t("vaultwelcome.what_happens_next")}>
            <li>
              <span className="box-number" aria-hidden="true">
                01
              </span>
              <span>
                <strong>{t("vaultwelcome.write_down_24_words")}</strong> {t("vaultwelcome.on_paper_in_order")}
              </span>
            </li>
            <li>
              <span className="box-number" aria-hidden="true">
                02
              </span>
              <span>
                <strong>{t("vaultwelcome.check_three_of_them")}</strong>
                {t("vaultwelcome.typed_from_your_paper")}
              </span>
            </li>
            <li>
              <span className="box-number" aria-hidden="true">
                03
              </span>
              <span>
                <strong>{t("vaultwelcome.set_a_password")}</strong> {t("vaultwelcome.that_unlocks_the_wallet_in_this")}
              </span>
            </li>
          </ol>
          <div className="actions">
            <Link className="button key-tag" to="/create">
              {t("vaultwelcome.create_a_wallet")}
            </Link>
            <span className="hint">{t("vaultwelcome.about_two_minutes")}</span>
          </div>
        </section>
        <section className="panel welcome-door door-restore" aria-labelledby="w-restore">
          <h2 id="w-restore">{t("vaultwelcome.restore_a_wallet")}</h2>
          <p>{t("vaultwelcome.type_the_24_recovery_words_of")}</p>
          <div className="actions">
            <Link className="button button-secondary" to="/restore">
              {t("vaultwelcome.restore_from_recovery_words")}
            </Link>
          </div>
        </section>
        <section className="panel welcome-door door-open" aria-labelledby="w-open">
          <h2 id="w-open">{t("vaultwelcome.open_a_wallet_file")}</h2>
          <p>{t("vaultwelcome.use_a_wallet_file_saved_from")}</p>
          <div className="actions">
            <Link className="button button-secondary" to="/open">
              {t("vaultwelcome.choose_a_wallet_file")}
            </Link>
          </div>
        </section>
      </div>
    </div>
  );
}
