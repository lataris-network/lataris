// Create, step 3 (wallet-password comp): the password, typed twice; an optional passphrase under
// "Advanced"; and where the wallet lives. On the tap: ask the browser to keep the data
// (`navigator.storage.persist()` needs the user's gesture), then seal the checked words under the password.

import { Field, Icon, passwordInput, secretInput } from "@ltr/ui-kit";
import { type FormEvent, useId, useRef, useState } from "react";
import { t } from "../../i18n/t";
import { checkNewPassword } from "../../pages/common";
import { useBrowserTitle, useFocusHeading, useOnboarding, vaultErrorText } from "../BrowserLayout";
import { useVault } from "../vault";
import { CreateSteps } from "./CreateWords";

/** The line that says what the wallet service sees (the design record's, word for word). */
export function ServiceLine() {
  return <p className="hint service-line">{t("createpassword.the_wallet_service_sees_the_addresses")}</p>;
}

export function CreatePassword({ sheets = false, onCreated }: { sheets?: boolean; onCreated: (persisted: boolean | null) => void }) {
  useBrowserTitle(t("createpassword.set_a_password"));
  const vault = useVault();
  const { hold, release } = useOnboarding();
  const heading = useFocusHeading();
  const id = useId();
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [phrase, setPhrase] = useState("");
  const [phraseAgain, setPhraseAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const advanced = useRef<HTMLDetailsElement>(null);

  const errors = checkNewPassword(pw, again);
  const phraseError = phrase !== phraseAgain ? t("createpassword.the_two_passphrases_are_different") : null;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (errors.password || errors.confirm) return;
    if (phraseError) {
      if (advanced.current) advanced.current.open = true;
      return;
    }
    setBusy(true);
    setError(null);
    hold();
    try {
      // The person's tap: the browser may ask to keep the data now. "No" is a normal answer.
      const persisted = await vault.requestPersist().catch(() => null);
      await vault.create(pw, phrase);
      setPw("");
      setAgain("");
      setPhrase("");
      setPhraseAgain("");
      onCreated(persisted);
    } catch (err) {
      release();
      setError(vaultErrorText(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack create">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("createpassword.set_a_password")}
        </h1>
        <CreateSteps current={2} />
      </div>
      <div className="flow">
        <form className="panel flow-plate" onSubmit={(e) => void submit(e)} noValidate>
          <div className="form">
            <Field
              id={`${id}-pw`}
              label={t("createpassword.wallet_password")}
              hint={t("createpassword.at_least_10_characters_it_unlocks_the")}
              error={tried ? errors.password : null}
            >
              {(p) => <input {...p} {...passwordInput("new-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />}
            </Field>
            <Field id={`${id}-again`} label={t("createpassword.type_it_again")} error={tried ? errors.confirm : null}>
              {(p) => (
                <input {...p} {...passwordInput("new-password")} type="password" value={again} onChange={(e) => setAgain(e.target.value)} />
              )}
            </Field>
            <details ref={advanced} className="advanced">
              <summary>
                <Icon name="disclosure" size={18} />
                {t("createpassword.advanced")}
              </summary>
              <div className="form">
                <p className="notice notice-warn">{t("createpassword.with_a_passphrase_the_words_alone_will")}</p>
                {sheets && <p className="notice notice-warn">{t("sheets.passphrase_never_on_a_sheet")}</p>}
                <Field
                  id={`${id}-phrase`}
                  label={t("createpassword.passphrase_optional")}
                  hint={t("createpassword.leave_it_empty_unless_you_want")}
                >
                  {(p) => <input {...p} {...secretInput} type="password" value={phrase} onChange={(e) => setPhrase(e.target.value)} />}
                </Field>
                <Field id={`${id}-phrase2`} label={t("createpassword.type_the_passphrase_again")} error={tried ? phraseError : null}>
                  {(p) => (
                    <input {...p} {...secretInput} type="password" value={phraseAgain} onChange={(e) => setPhraseAgain(e.target.value)} />
                  )}
                </Field>
              </div>
            </details>
            {error && (
              <p className="field-error" role="alert">
                {error}
              </p>
            )}
            <div className="actions">
              <button type="submit" className="key-tag" disabled={busy} aria-busy={busy || undefined}>
                {busy ? t("createpassword.creating_this_takes_a_few_seconds") : t("createpassword.create_the_wallet")}
              </button>
            </div>
          </div>
        </form>
        <aside className="flow-aside where" aria-labelledby="where">
          <h2 id="where" className="context-label">
            {t("createpassword.where_your_wallet_lives")}
          </h2>
          <dl className="ledger">
            <div className="ledger-row">
              <dt>{t("createpassword.keys")}</dt>
              <dd className="ledger-text">{t("createpassword.made_in_this_browser_they_never_leave")}</dd>
            </div>
            <div className="ledger-row">
              <dt>{t("createpassword.password")}</dt>
              <dd className="ledger-text">{t("createpassword.seals_the_wallet_on_this_device")}</dd>
            </div>
            <div className="ledger-row">
              <dt>{t("createpassword.recovery_words")}</dt>
              <dd className="ledger-text">{t("createpassword.restore_it_on_any_device_even")}</dd>
            </div>
          </dl>
          <ServiceLine />
        </aside>
      </div>
    </div>
  );
}
