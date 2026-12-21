import { Field, Icon, Panel, secretInput } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useNavigate } from "react-router";
import { wallet } from "../api";
import { usePageTitle } from "../layout";
import { SecretScreen } from "../screen";
import { checkNewPassword, errorText, NewPassword } from "./common";
import { problemOf, SheetsEntry } from "./SheetsEntry";
import { t } from "../i18n/t";

// Two facts the route in App.tsx needs. The service counts the wallet as loaded before it answers the
// restore, and the page polls it every 1.5 s: a poll in that gap used to turn this route into a plain
// redirect to "/", racing the navigation below, and the "Wallet restored" notice (carried by the
// navigation) was lost on a slow machine. So while the restore is in flight the route keeps this page up
// (the "Restoring…" button), and once it is done any redirect from here carries the notice too.
let restoreInFlight = false;
let restoredHere = false;
export const isRestoring = () => restoreInFlight;
export const restoredState = () => (restoredHere ? { restored: true } : null);

export function RestorePage() {
  usePageTitle(t("restore.restore_a_wallet"));
  const client = useQueryClient();
  const navigate = useNavigate();
  // What the wallet is restored from: its 24 words, or sheets of split recovery words (docs/WALLET.md).
  const [mode, setMode] = useState<"words" | "sheets">("words");
  const [words, setWords] = useState("");
  const [passphrase, setPassphrase] = useState("");
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const list = words.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const wordsError = list.length !== 24 ? t("restore.enter_all_24_words_length_so", { length: list.length }) : null;
  const pwErrors = checkNewPassword(pw, again);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (wordsError || pwErrors.password || pwErrors.confirm) return;
    setBusy(true);
    setError(null);
    restoreInFlight = true;
    try {
      await wallet.restore(pw, list.join(" "), passphrase);
      restoredHere = true;
      // Leave this page before the wallet shows as loaded (which retires the route).
      void navigate("/", { state: { restored: true } });
      void client.invalidateQueries({ queryKey: ["info"] });
    } catch (err) {
      setError(errorText(err));
    } finally {
      restoreInFlight = false;
      setBusy(false);
    }
  };
  // Sheets: each is read as it is entered; the last one restores the wallet (the 24 words are never typed or shown).
  const runSheets = async (list: string[]) => {
    restoreInFlight = true;
    try {
      await wallet.restoreFromSheets(pw, list, passphrase);
      restoredHere = true;
      void navigate("/", { state: { restored: true } });
      void client.invalidateQueries({ queryKey: ["info"] });
      return null;
    } catch (err) {
      const p = problemOf(err);
      if (p !== null) return p;
      throw err;
    } finally {
      restoreInFlight = false;
    }
  };
  const passphraseField = (note: boolean) => (
    <details>
      <summary>
        <Icon name="disclosure" size={18} />
        {t("restore.advanced_recovery_passphrase")}
      </summary>
      <Field
        id="passphrase"
        label={t("restore.recovery_passphrase_optional")}
        hint={
          note ? (
            <>
              {t("restore.only_if_you_set_one_when")} {t("sheets.passphrase_never_on_a_sheet")}
            </>
          ) : (
            t("restore.only_if_you_set_one_when")
          )
        }
      >
        {(p) => (
          <input {...p} {...secretInput} type="password" value={passphrase} onChange={(e) => setPassphrase(e.target.value)} />
        )}
      </Field>
    </details>
  );
  // Recovery words and a recovery passphrase are typed here: a secret screen (no screenshot in the app).
  return (
    <SecretScreen>
    <div className="stack restore">
      <div className="page-head">
        <h1>{t("restore.restore_a_wallet")}</h1>
      </div>
      <div className="flow">
      {/* Read before the form (first on a phone), beside it on a wide screen. */}
      <div className="flow-aside">
        <div className="notice notice-warn">
          <p>
            <strong>{t("restore.payment_requests_do_not_come_back")}</strong>{t("restore.the_words_restore_your_coins_and")}
          </p>
          <p>{t("restore.do_not_let_anyone_pay_an")}</p>
        </div>
      </div>
      <Panel className="flow-plate">
      <fieldset className="restore-with">
        <legend>{t("sheets.restore_with")}</legend>
        <label className="check">
          <input type="radio" name="restore-with" checked={mode === "words"} onChange={() => setMode("words")} />
          <span>{t("sheets.the_24_words")}</span>
        </label>
        <label className="check">
          <input type="radio" name="restore-with" checked={mode === "sheets"} onChange={() => setMode("sheets")} />
          <span>{t("sheets.sheets")}</span>
        </label>
      </fieldset>
      {mode === "sheets" ? (
        <div className="stack-s">
          <p>{t("sheets.enter_the_sheets_one_at_a_time")}</p>
          <SheetsEntry
            key="sheets"
            run={runSheets}
            onFinished={() => undefined}
            lastLabel={t("restore.restore_the_wallet")}
            canSubmit={!pwErrors.password && !pwErrors.confirm}
            extra={
              <>
                {passphraseField(true)}
                <NewPassword value={pw} confirm={again} onChange={setPw} onConfirm={setAgain} errors={pw || again ? pwErrors : {}} />
              </>
            }
          />
        </div>
      ) : (
      <form className="form" onSubmit={submit} noValidate>
        <Field
          id="words"
          label={t("restore.recovery_words")}
          hint={t("restore.the_24_words_in_order_separated", { length: list.length })}
          error={tried ? wordsError : null}
        >
          {(p) => (
            <textarea
              {...p}
              {...secretInput}
              value={words}
              onChange={(e) => setWords(e.target.value)}
            />
          )}
        </Field>
        {passphraseField(false)}
        <NewPassword value={pw} confirm={again} onChange={setPw} onConfirm={setAgain} errors={tried ? pwErrors : {}} />
        {error && (
          <p className="field-error" role="alert">
            {error}
          </p>
        )}
        <div className="actions">
          <button type="submit" className="key-tag" disabled={busy} aria-busy={busy || undefined}>
            {busy ? t("restore.restoring") : t("restore.restore_the_wallet")}
          </button>
        </div>
      </form>
      )}
      </Panel>
      </div>
    </div>
    </SecretScreen>
  );
}
