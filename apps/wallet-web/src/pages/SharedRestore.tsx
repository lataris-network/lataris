// Restore a shared wallet as one of its cosigners (docs/WALLET.md, "Shared wallets", "Restore"): the setup file, then that
// cosigner's 24 words (or the sheets of split words) and a new password. The service checks every key of the file, that
// the keys give the fingerprint the file names, and that the words are one of its cosigners'; nothing is written before
// the person has compared all 40 digits. The wallet then hands out no address until it has scanned the chain.
import { Field, Icon, Ledger, Panel, secretInput } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type ChangeEvent, type FormEvent, useRef, useState } from "react";
import { Navigate, useNavigate } from "react-router";
import { ApiError, type RestoreShared, type SharedSetup, wallet } from "../api";
import { usePageTitle } from "../layout";
import { SecretScreen } from "../screen";
import { useSession } from "../session";
import { MAX_SETUP_BYTES, readSetupFile, restoreCommand, restoreShared, type SetupFile } from "../shared";
import { useWalletInfo } from "../wallet";
import { checkNewPassword, errorText, NewPassword, Steps } from "./common";
import { CompareStep, Fingerprint } from "./SharedParts";
import { problemOf, SheetsEntry } from "./SheetsEntry";
import { t } from "../i18n/t";

type Step = "file" | "words" | "compare";
const ORDER: Step[] = ["file", "words", "compare"];

/** The sentence of a refused restore: words that are none of the setup's cosigners' are named as such here. */
export function restoreRefusal(e: unknown): string {
  return e instanceof ApiError && e.reason === "multisig_not_a_cosigner" ? t("shared.words_not_in_the_setup") : errorText(e);
}

export function SharedRestorePage() {
  const info = useWalletInfo().data;
  const { state } = useSession();
  const network = state.status === "ready" ? (state.network ?? "") : "";
  const client = useQueryClient();
  const navigate = useNavigate();
  const [step, setStep] = useState<Step>("file");
  const [setup, setSetup] = useState<SetupFile | null>(null);
  // What the dry run was made of: the last call is the same, but for writing.
  const [asked, setAsked] = useState<RestoreShared | null>(null);
  const [preview, setPreview] = useState<SharedSetup | null>(null);
  const [compared, setCompared] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const writing = useRef(false);
  const title = t("shared.restore_a_shared_wallet");
  usePageTitle(title);

  const go = (s: Step) => {
    setError(null);
    setStep(s);
    requestAnimationFrame(() => heading.current?.focus());
  };
  /** The setup these words belong to, as the service computes it; thrown as the service refused it. */
  const look = async (r: RestoreShared) => {
    const p = await wallet.restoreMultisig({ ...r, dryRun: true });
    setAsked(r);
    setPreview(p);
    setCompared(false);
    go("compare");
  };
  const restore = async () => {
    if (!asked || !preview || !compared || busy) return;
    setBusy(true);
    setError(null);
    writing.current = true;
    try {
      await restoreShared(wallet, asked, preview, compared);
      setAsked(null);
      void navigate("/", { state: { restored: true } });
      void client.invalidateQueries();
    } catch (e) {
      writing.current = false;
      setError(restoreRefusal(e));
    } finally {
      setBusy(false);
    }
  };
  if (info?.loaded === true && !writing.current) return <Navigate to="/" replace />;
  return (
    <div className="stack restore">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {title}
        </h1>
        <Steps label={t("common.steps")} steps={[t("shared.step_setup_file"), t("create.step_words"), t("shared.step_compare")]} current={ORDER.indexOf(step)} />
      </div>
      <div className="flow">
        <Panel className="flow-plate stack-s">
          {step === "file" && (
            <FileStep
              network={network}
              command={restoreCommand(info)}
              setup={setup}
              onSetup={setSetup}
              onNext={() => go("words")}
            />
          )}
          {step === "words" && setup && (
            <SecretScreen>
              <WordsStep setup={setup} look={look} onBack={() => go("file")} />
            </SecretScreen>
          )}
          {step === "compare" && (
            <CompareStep
              setup={preview}
              busy={busy}
              error={error}
              compared={compared}
              ask={t("shared.compare_the_restored")}
              tick={t("shared.this_is_my_shared_wallet")}
              action={t("restore.restore_the_wallet")}
              onCompared={setCompared}
              onBack={() => go("words")}
              onAction={() => void restore()}
            />
          )}
        </Panel>
      </div>
    </div>
  );
}

/** (a) The setup file: read here only for being one, of this network and complete; the service checks its keys. One too large
 * for this page is restored with `command`, whatever its size. */
export function FileStep({
  network,
  command,
  setup,
  onSetup,
  onNext,
}: {
  network: string;
  command: string | null;
  setup: SetupFile | null;
  onSetup: (s: SetupFile | null) => void;
  onNext: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const [tooLarge, setTooLarge] = useState(false);
  const onFile = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    onSetup(null);
    setTooLarge(file.size > MAX_SETUP_BYTES);
    if (file.size > MAX_SETUP_BYTES) {
      setError(t("shared.setup_file_too_large"));
      return;
    }
    const r = readSetupFile(await file.text(), network);
    setError(r.ok ? null : r.error);
    onSetup(r.ok ? r.setup : null);
  };
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        if (setup) onNext();
      }}
      noValidate
    >
      <p>{t("shared.restore_lede")}</p>
      <Field id="shared-setup-file" label={t("shared.choose_the_setup_file")} error={error}>
        {(p) => <input {...p} type="file" accept=".json,application/json,text/plain" onChange={(e) => void onFile(e)} />}
      </Field>
      {tooLarge && <RestoreCommand command={command} />}
      {setup && (
        <>
          <Fingerprint id={setup.setupId} label={t("shared.fingerprint")} />
          <Ledger rows={[{ label: t("shared.signatures_needed"), value: t("shared.m_of_n", { m: setup.threshold, n: setup.cosigners.length }) }]} />
        </>
      )}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={!setup}>
          {t("create.continue")}
        </button>
      </div>
    </form>
  );
}

/** The command that restores from a setup file too large for this page, and how to run it. */
export function RestoreCommand({ command }: { command: string | null }) {
  if (command === null) return null;
  return (
    <div className="notice stack-s" role="note">
      <p>
        {t("shared.restore_on_the_command_line")} <code dir="ltr">{command}</code>
      </p>
      <p>{t("shared.restore_command_note")}</p>
    </div>
  );
}

/** (b) This cosigner's words, or the sheets of split words, their passphrase, and a new password for this device. */
export function WordsStep({ setup, look, onBack }: { setup: SetupFile; look: (r: RestoreShared) => Promise<void>; onBack: () => void }) {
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
    if (wordsError || pwErrors.password || pwErrors.confirm || busy) return;
    setBusy(true);
    setError(null);
    try {
      await look({ setup, words: { mnemonic: list.join(" ") }, passphrase, password: pw });
    } catch (err) {
      setError(restoreRefusal(err));
    } finally {
      setBusy(false);
    }
  };
  // Each sheet is read as it is entered; the last one leads on (the 24 words are never typed or shown).
  const runSheets = async (sheets: string[]) => {
    try {
      await look({ setup, words: { sheets }, passphrase, password: pw });
      return null;
    } catch (err) {
      const p = problemOf(err);
      if (p !== null && p.reason.startsWith("share")) return p;
      throw err;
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
          <>
            {t("shared.restore_passphrase_hint")}
            {note && <> {t("sheets.passphrase_never_on_a_sheet")}</>}
          </>
        }
      >
        {(p) => <input {...p} {...secretInput} type="password" value={passphrase} onChange={(e) => setPassphrase(e.target.value)} />}
      </Field>
    </details>
  );
  return (
    <div className="stack-s">
      <fieldset className="restore-with">
        <legend>{t("sheets.restore_with")}</legend>
        {(["words", "sheets"] as const).map((k) => (
          <label className="check" key={k}>
            <input type="radio" name="restore-with" checked={mode === k} onChange={() => setMode(k)} />
            <span>{k === "words" ? t("sheets.the_24_words") : t("sheets.sheets")}</span>
          </label>
        ))}
      </fieldset>
      {mode === "sheets" ? (
        <>
          <p>{t("sheets.enter_the_sheets_one_at_a_time")}</p>
          <SheetsEntry
            run={runSheets}
            onFinished={() => undefined}
            lastLabel={t("create.continue")}
            canSubmit={!pwErrors.password && !pwErrors.confirm}
            fail={restoreRefusal}
            extra={
              <>
                {passphraseField(true)}
                <NewPassword value={pw} confirm={again} onChange={setPw} onConfirm={setAgain} errors={pw || again ? pwErrors : {}} />
              </>
            }
          />
          <div className="actions">
            <button type="button" className="button-quiet" onClick={onBack}>
              {t("shared.back")}
            </button>
          </div>
        </>
      ) : (
        <form className="form" onSubmit={(e) => void submit(e)} noValidate>
          <Field
            id="words"
            label={t("restore.recovery_words")}
            hint={t("restore.the_24_words_in_order_separated", { length: list.length })}
            error={tried ? wordsError : null}
          >
            {(p) => <textarea {...p} {...secretInput} value={words} onChange={(e) => setWords(e.target.value)} />}
          </Field>
          {passphraseField(false)}
          <NewPassword value={pw} confirm={again} onChange={setPw} onConfirm={setAgain} errors={tried ? pwErrors : {}} />
          {error && (
            <p className="field-error" role="alert">
              {error}
            </p>
          )}
          {busy && <p role="status">{t("shared.reading_the_keys")}</p>}
          <div className="actions">
            <button type="submit" className="key-tag" disabled={busy} aria-busy={busy || undefined}>
              {t("create.continue")}
            </button>
            <button type="button" className="button-quiet" onClick={onBack} disabled={busy}>
              {t("shared.back")}
            </button>
          </div>
        </form>
      )}
    </div>
  );
}
