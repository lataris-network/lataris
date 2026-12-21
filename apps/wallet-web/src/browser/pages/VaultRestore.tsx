// Restore from the 24 recovery words: a new password for this browser, then the scan (the wallet service is
// asked about addresses until it has nothing more) and its result. With `?replace=1` (forgot the password)
// the old wallet file can be saved first, and the old wallet is replaced only after the restore succeeded.

import { Field, formatNumber, Icon, passwordInput, secretInput, Status } from "@ltr/ui-kit";
import { type FormEvent, useId, useState } from "react";
import { useNavigate, useSearchParams } from "react-router";
import { t } from "../../i18n/t";
import { checkNewPassword } from "../../pages/common";
import { SheetsEntry } from "../../pages/SheetsEntry";
import { useBrowserTitle, useFocusHeading, useOnboarding, vaultErrorText } from "../BrowserLayout";
import { type Restored, type ScanProgress, useVault } from "../vault";
import { ServiceLine } from "./CreatePassword";
import { saveWalletFile, TapAgain, toWalletFile, useWalletFile } from "./KeepData";
import { markJustRestored } from "./Dashboard";

/** The scan while it runs (a live line) and what it found. */
export function ScanStatus({ progress, restored }: { progress: ScanProgress | null; restored: Restored | null }) {
  if (restored) {
    return (
      <p className="scan-result" role="status">
        <Status kind="done">
          {restored.lastUsed === null
            ? t("vaultrestore.restored_no_address_has_been_used")
            : t("vaultrestore.restored_n_addresses_last_used_index", {
                count: restored.addresses,
                k: formatNumber(restored.lastUsed),
              })}
        </Status>
      </p>
    );
  }
  return (
    <p className="scan-progress" role="status" aria-live="polite">
      {progress
        ? t("vaultrestore.asked_about_n_addresses_found_m", {
            addresses: t("common.n_addresses", { count: progress.keys }),
            payments: t("common.n_payments", { count: progress.found }),
          })
        : t("vaultrestore.starting_the_scan")}
    </p>
  );
}

/** 24 words, split on any white space, lower case. */
export function splitWords(text: string): string[] {
  return text.toLowerCase().split(/\s+/u).filter(Boolean);
}

export function VaultRestore() {
  useBrowserTitle(t("vaultrestore.restore_your_wallet"));
  const vault = useVault();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const replace = params.get("replace") === "1";
  const { hold, release } = useOnboarding();
  const heading = useFocusHeading();
  const id = useId();
  // What the wallet is restored from: its 24 words, or sheets of split recovery words (docs/WALLET.md).
  const [mode, setMode] = useState<"words" | "sheets">("words");
  const [text, setText] = useState("");
  const [phrase, setPhrase] = useState("");
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [scanning, setScanning] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [restored, setRestored] = useState<Restored | null>(null);
  const { file: oldFile, refresh: refreshOld } = useWalletFile(replace);
  const [saved, setSaved] = useState(false);
  const [tapAgain, setTapAgain] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  const count = splitWords(text).length;
  const errors = checkNewPassword(pw, again);
  const wordsError = tried && count !== 24 ? t("vaultrestore.enter_all_24_words_you_typed_n", { n: count }) : null;

  const saveOld = async () => {
    setSaveError(null);
    setTapAgain(false);
    try {
      const result = await saveWalletFile(oldFile ?? toWalletFile(await vault.exportFile()));
      if (result === "saved") refreshOld();
      setSaved(result === "saved");
      setTapAgain(result === "retry");
    } catch (e) {
      setSaveError(vaultErrorText(e));
    }
  };

  /** Start the restore with what was typed: nothing typed stays in the page while the scan runs. */
  const launch = async (call: (o: { replace: boolean; onProgress: (p: ScanProgress) => void }) => Promise<Restored>) => {
    setText("");
    setPhrase("");
    setPw("");
    setAgain("");
    setTried(false);
    setError(null);
    setScanning(true);
    setProgress(null);
    hold();
    // The person's tap: the browser may ask to keep the data now. Nobody waits for the answer.
    void vault.requestPersist().catch(() => null);
    try {
      setRestored(await call({ replace, onProgress: setProgress }));
    } catch (err) {
      release();
      setError(vaultErrorText(err));
    } finally {
      setScanning(false);
    }
  };

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (count !== 24 || errors.password || errors.confirm) return;
    const words = splitWords(text).join(" ");
    const secret = { phrase, pw };
    await launch((o) => vault.restore(words, secret.phrase, secret.pw, o));
  };

  // Sheets: the core reads each as it is entered (a word that is not on the list is named by its position, and the
  // first valid sheet says how many are needed); once the last is in, the restore starts.
  const runSheets = async (list: string[]) => {
    const problem = await vault.sheetsProblem(list);
    if (problem !== null) return problem;
    const secret = { phrase, pw };
    void launch((o) => vault.restoreSheets(list, secret.phrase, secret.pw, o));
    return null;
  };

  const passphraseField = (note: boolean) => (
    <details className="advanced">
      <summary>
        <Icon name="disclosure" size={18} />
        {t("vaultrestore.advanced")}
      </summary>
      <Field
        id={`${id}-phrase`}
        label={t("vaultrestore.passphrase_optional")}
        hint={
          note ? (
            <>
              {t("vaultrestore.only_if_you_set_one_when")} {t("sheets.passphrase_never_on_a_sheet")}
            </>
          ) : (
            t("vaultrestore.only_if_you_set_one_when")
          )
        }
      >
        {(p) => <input {...p} {...secretInput} type="password" value={phrase} onChange={(e) => setPhrase(e.target.value)} />}
      </Field>
    </details>
  );

  const finish = () => {
    release();
    markJustRestored();
    void navigate("/", { replace: true, state: { restored: true } });
  };

  return (
    <div className="stack restore">
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("vaultrestore.restore_your_wallet")}
        </h1>
      </div>
      <div className="flow">
        <div className="panel flow-plate stack-s">
          {replace && !scanning && !restored && (
            <section className="stack-s" aria-labelledby={`${id}-old`}>
              <h2 id={`${id}-old`} className="context-label">
                {t("vaultrestore.the_wallet_now_in_this_browser")}
              </h2>
              <p>{t("vaultrestore.restoring_replaces_it_only_after_it")}</p>
              <div className="actions">
                <button type="button" className="button-secondary" onClick={() => void saveOld()}>
                  {t("vaultrestore.download_this_browsers_wallet_file_first")}
                </button>
                {saved && <Status kind="done">{t("vaultrestore.wallet_file_saved")}</Status>}
              </div>
              <TapAgain show={tapAgain} />
              {saveError && (
                <p className="field-error" role="alert">
                  {saveError}
                </p>
              )}
            </section>
          )}
          {restored ? (
            <>
              <ScanStatus progress={null} restored={restored} />
              <div className="actions">
                <button type="button" className="key-tag" onClick={finish}>
                  {t("vaultrestore.continue")}
                </button>
              </div>
            </>
          ) : scanning ? (
            <>
              <p>{t("vaultrestore.looking_for_your_payments_this_can_take")}</p>
              <ScanStatus progress={progress} restored={null} />
            </>
          ) : (
            <>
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
                  {error && (
                    <p className="field-error" role="alert">
                      {error}
                    </p>
                  )}
                  <SheetsEntry
                    run={runSheets}
                    fail={vaultErrorText}
                    onFinished={() => undefined}
                    lastLabel={t("vaultrestore.restore_the_wallet")}
                    canSubmit={!errors.password && !errors.confirm}
                    extra={
                      <>
                        {passphraseField(true)}
                        <Field
                          id={`${id}-pw`}
                          label={t("vaultrestore.new_wallet_password")}
                          hint={t("vaultrestore.at_least_10_characters_it_unlocks_the")}
                          error={pw ? errors.password : null}
                        >
                          {(p) => <input {...p} {...passwordInput("new-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />}
                        </Field>
                        <Field id={`${id}-again`} label={t("vaultrestore.type_it_again")} error={again ? errors.confirm : null}>
                          {(p) => (
                            <input {...p} {...passwordInput("new-password")} type="password" value={again} onChange={(e) => setAgain(e.target.value)} />
                          )}
                        </Field>
                      </>
                    }
                  />
                </div>
              ) : (
            <form className="form" onSubmit={(e) => void submit(e)} noValidate>
              <Field
                id={`${id}-words`}
                label={t("vaultrestore.recovery_words")}
                hint={t("vaultrestore.the_24_words_in_order_separated")}
                error={wordsError}
              >
                {(p) => (
                  <textarea {...p} {...secretInput} rows={4} value={text} onChange={(e) => setText(e.target.value)} />
                )}
              </Field>
              <Field
                id={`${id}-pw`}
                label={t("vaultrestore.new_wallet_password")}
                hint={t("vaultrestore.at_least_10_characters_it_unlocks_the")}
                error={tried ? errors.password : null}
              >
                {(p) => <input {...p} {...passwordInput("new-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />}
              </Field>
              <Field id={`${id}-again`} label={t("vaultrestore.type_it_again")} error={tried ? errors.confirm : null}>
                {(p) => (
                  <input {...p} {...passwordInput("new-password")} type="password" value={again} onChange={(e) => setAgain(e.target.value)} />
                )}
              </Field>
              {passphraseField(false)}
              {error && (
                <p className="field-error" role="alert">
                  {error}
                </p>
              )}
              <div className="actions">
                <button type="submit" className="key-tag">
                  {t("vaultrestore.restore_the_wallet")}
                </button>
              </div>
            </form>
              )}
            </>
          )}
        </div>
        <aside className="flow-aside">
          <p className="hint">{t("vaultrestore.nothing_typed_here_leaves_this_browser")}</p>
          <ServiceLine />
        </aside>
      </div>
    </div>
  );
}
