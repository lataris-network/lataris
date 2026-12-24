import { Field, Hash, Ledger, passwordInput, secretInput, ThemeSwitch, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type ChangeEvent, type FormEvent, useEffect, useId, useState } from "react";
import { Link } from "react-router";
import { type ContactLabel, type LabelImport, wallet } from "../api";
import { usePageTitle } from "../layout";
import { registerPaymentLinks, type Registration } from "../protocol";
import { MIN_GAP, parseGap, scanProgress, suggestedGap } from "../rescan";
import { SecretScreen } from "../screen";
import { useSession } from "../session";
import { displayLabel } from "../text";
import { isShared } from "../shared";
import { useWalletInfo } from "../wallet";
import { BIOMETRIC_QUERY, BiometricSettings } from "./Biometric";
import { NetworkConnection, NetworkSettings } from "./NetworkSettings";
import { SignerConnection, SignerModeSettings } from "./Signer";
import { useMode } from "../signer";
import { checkNewPassword, errorText, NewPassword, Section } from "./common";
import { SharedSettings } from "./SharedSettings";
import { problemOf, SheetsEntry } from "./SheetsEntry";
import { WalletLanguageMenu } from "../i18n/language";
import { t } from "../i18n/t";

export function ChangePassword() {
  const announce = useAnnounce();
  const client = useQueryClient();
  const id = useId();
  const [old, setOld] = useState("");
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const errors = checkNewPassword(pw, again);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    setDone(false);
    if (errors.password || errors.confirm || !old) return;
    setError(null);
    try {
      await wallet.changePassword(old, pw);
      setOld("");
      setPw("");
      setAgain("");
      setTried(false);
      setDone(true);
      announce(t("settings.password_changed"));
      // A new password turns biometric unlock off (the Android app): its section says so.
      void client.invalidateQueries({ queryKey: BIOMETRIC_QUERY });
    } catch (err) {
      setError(errorText(err));
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <Field id={`${id}-old`} label={t("settings.current_password")} error={tried && !old ? t("settings.enter_the_current_password") : error}>
        {(p) => (
          <input {...p} {...passwordInput("current-password")} type="password" value={old} onChange={(e) => setOld(e.target.value)} />
        )}
      </Field>
      <NewPassword label={t("settings.new_password")} value={pw} confirm={again} onChange={setPw} onConfirm={setAgain} errors={tried ? errors : {}} />
      {done && <p role="status">{t("settings.the_password_is_changed")}</p>}
      <div className="actions">
        <button type="submit" className="button-secondary">{t("settings.change_password")}</button>
      </div>
    </form>
  );
}

/** The word fields of the paper-copy check: one text field for each word asked (`positions`, 1-based). Words are typed
 * here, so each field is `secretInput` (src/secretfields.test.ts renders it). */
export function PaperCopyWords({
  id,
  positions,
  answers,
  onAnswer,
}: {
  id: string;
  positions: number[];
  answers: string[];
  onAnswer: (i: number, value: string) => void;
}) {
  return (
    <>
      {positions.map((pos, i) => (
        <Field key={pos} id={`${id}-w${pos}`} label={t("settings.word_pos", { pos })}>
          {(p) => <input {...p} {...secretInput} value={answers[i] ?? ""} onChange={(e) => onAnswer(i, e.target.value)} />}
        </Field>
      ))}
    </>
  );
}

/** Check a paper copy of the recovery words. The browser never sees the words after the wallet is
 * created (review finding R-11): the service asks for three of them and says only whether they match. */
function CheckWords() {
  const id = useId();
  const [positions, setPositions] = useState<number[] | null>(null);
  const [answers, setAnswers] = useState<string[]>([]);
  const [password, setPassword] = useState("");
  const [result, setResult] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  const start = async () => {
    setError(null);
    setResult(null);
    try {
      const c = await wallet.recoveryChallenge();
      setPositions(c.positions);
      setAnswers(c.positions.map(() => ""));
    } catch (err) {
      setError(errorText(err));
    }
  };
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    try {
      const r = await wallet.checkRecoveryWords(password, answers);
      setResult(r.correct);
    } catch (err) {
      setError(errorText(err));
    }
    // One answer per check: the next try asks for other words.
    setPositions(null);
    setPassword("");
  };
  if (!positions) {
    return (
      <div className="stack">
        {result === true && <p role="status">{t("settings.your_paper_copy_matches")}</p>}
        {result === false && (
          <p role="alert" className="notice notice-warn">
            {t("settings.those_words_do_not_match_look")}
          </p>
        )}
        {error && (
          <p className="field-error" role="alert">
            {error}
          </p>
        )}
        <p>{t("settings.check_your_paper_copy_of_the")}</p>
        <div className="actions">
          <button type="button" className="button-secondary" onClick={() => void start()}>
            {t("settings.check_my_paper_copy")}
          </button>
        </div>
      </div>
    );
  }
  // Recovery words are typed here: a secret screen (no screenshot in the app).
  return (
    <SecretScreen>
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <PaperCopyWords id={id} positions={positions} answers={answers} onAnswer={(i, v) => setAnswers(answers.map((a, j) => (j === i ? v : a)))} />
      <Field id={`${id}-pw`} label={t("settings.wallet_password")} error={error}>
        {(p) => (
          <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
        )}
      </Field>
      <div className="actions">
        <button type="submit" className="button-secondary" disabled={!password || answers.some((a) => !a.trim())}>
          {t("settings.check_the_words")}
        </button>
      </div>
    </form>
    </SecretScreen>
  );
}

/**
 * Check your sheets (split recovery words, docs/WALLET.md): enter as many sheets as the set needs, one at a time, and
 * the service says whether they restore this wallet (`checkrecoverysheets`, with the wallet password). Nothing is
 * shown and nothing changes. A browser session may do this only while a new wallet's backup is still being checked
 * (R-11); after that the service refuses, and the sentence says where the check can still be made.
 */
function CheckSheets() {
  const id = useId();
  const [password, setPassword] = useState("");
  const [open, setOpen] = useState(false);
  const [passed, setPassed] = useState(false);
  const run = async (list: string[]) => {
    try {
      const r = await wallet.checkRecoverySheets(password, list);
      return r.correct ? null : ("mismatch" as const);
    } catch (err) {
      const p = problemOf(err);
      if (p !== null) return p;
      throw err;
    }
  };
  if (!open) {
    return (
      <div className="stack">
        {passed && <p role="status">{t("sheets.your_sheets_restore_this_wallet")}</p>}
        <p>{t("sheets.check_that_your_sheets_restore_this_wallet")}</p>
        <div className="actions">
          <button
            type="button"
            className="button-secondary"
            onClick={() => {
              setPassed(false);
              setOpen(true);
            }}
          >
            {t("sheets.check_my_sheets")}
          </button>
        </div>
      </div>
    );
  }
  // Sheets are typed here: a secret screen (no screenshot in the app).
  return (
    <SecretScreen>
      <SheetsEntry
        run={run}
        lastLabel={t("sheets.check_the_sheets")}
        canSubmit={password !== ""}
        onFinished={() => {
          setPassword("");
          setPassed(true);
          setOpen(false);
        }}
        extra={
          <Field id={`${id}-pw`} label={t("settings.wallet_password")}>
            {(p) => (
              <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
            )}
          </Field>
        }
      />
    </SecretScreen>
  );
}

/** "Check your sheets", for a wallet whose recovery words can be split: not a watch-only wallet, which has none, nor a
 * shared wallet, whose cosigner's words are kept as the 24 words. */
function SheetsSection() {
  const info = useWalletInfo().data;
  if (info?.loaded !== true || info.kind !== "hd") return null;
  return (
    <Section title={t("sheets.check_your_sheets")}>
      <CheckSheets />
    </Section>
  );
}

/** The longest a browser may unlock the wallet for (review finding R-11): the scan may need to make
 * more keys past a payment it finds, so it is unlocked for all of it. */
const RESCAN_UNLOCK_SECS = 300;

/**
 * "Look further for payments" (SPEC [WAL-5]): a restore finds payments only within the window of
 * unused addresses it scans past the last paid one. A rescan with a wider window makes those keys
 * and scans the chain again from the birth height; the window is kept.
 */
function LookFurther() {
  const id = useId();
  const announce = useAnnounce();
  const query = useWalletInfo();
  const info = query.data?.loaded ? query.data : undefined;
  const [text, setText] = useState<string | null>(null);
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [run, setRun] = useState<{ startedAt: number; window: number; unlockedHere: boolean; finished: boolean } | null>(
    null,
  );
  const progress = info && run ? scanProgress(info, query.dataUpdatedAt, run.startedAt) : null;
  const done = progress?.state === "done";
  useEffect(() => {
    if (!done || !run || run.finished) return;
    setRun({ ...run, finished: true });
    announce(t("settings.the_wallet_has_looked_further"));
    // Unlocked here for the scan only: locked again now that it is done.
    if (run.unlockedHere) void wallet.lock().catch(() => undefined);
  }, [done, run, announce]);
  if (!info) return null;
  if (info.kind !== "hd") return <p>{t("settings.this_wallet_cannot_make_keys_itself")}</p>;
  // A wallet service older than this page does not report its window: "—" with the reason, never
  // "undefined" or NaN, and no rescan whose bounds are unknown.
  if (!Number.isSafeInteger(info.gap_window) || !Number.isSafeInteger(info.gap_window_max)) {
    return (
      <>
        <Ledger
          rows={[
            { label: t("settings.addresses_looked_past_the_last_paid"), value: "—" },
            { label: t("settings.widest_window_a_rescan_may"), value: "—" },
          ]}
        />
        <p>{t("settings.this_wallet_service_does_not_report")}</p>
      </>
    );
  }
  const value = text ?? String(suggestedGap(info));
  const scanning = progress !== null && progress.state !== "done";
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const parsed = parseGap(value, info.gap_window_max);
    if ("error" in parsed) {
      setError(parsed.error);
      return;
    }
    setError(null);
    setBusy(true);
    const unlockHere = info.locked;
    try {
      if (unlockHere) await wallet.unlock(password, RESCAN_UNLOCK_SECS);
      const r = await wallet.rescan(parsed.gap);
      setRun({ startedAt: Date.now(), window: r.gap_window, unlockedHere: unlockHere, finished: false });
      void query.refetch();
    } catch (err) {
      setError(errorText(err));
      if (unlockHere) await wallet.lock().catch(() => undefined);
    } finally {
      setPassword("");
      setBusy(false);
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <p>{t("settings.a_restored_wallet_finds_payments_up", { count: info.gap_window })}</p>
      <p>{t("settings.look_further_the_wallet_makes_the", { birth: info.birth_height })}</p>
      {info.gap_window_set !== null && <p>{t("settings.this_wallet_already_looks_window", { count: info.gap_window_set })}</p>}
      <Field
        id={`${id}-gap`}
        label={t("settings.addresses_to_look_past_the_last")}
        hint={t("settings.from_min_to_max_each_address", { min: MIN_GAP, max: info.gap_window_max })}
        error={error}
      >
        {(p) => <input {...p} inputMode="numeric" autoComplete="off" value={value} onChange={(e) => setText(e.target.value)} />}
      </Field>
      {info.locked && !scanning && (
        <Field id={`${id}-pw`} label={t("settings.wallet_password")} hint={t("settings.the_wallet_is_unlocked_for_five")}>
          {(p) => (
            <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
          )}
        </Field>
      )}
      <div className="actions">
        <button type="submit" className="button-secondary" disabled={busy || scanning || (info.locked && !password)}>
          {busy ? t("settings.starting") : t("settings.look_further")}
        </button>
      </div>
      {progress?.state === "starting" && <p role="status">{t("settings.scanning")}</p>}
      {progress?.state === "scanning" && (
        <p role="status">
          <progress max={100} value={progress.percent} aria-label={t("settings.scan_progress")} />{" "}
          {progress.tip === null
            ? t("settings.scanning")
            : t("settings.scanning_block_at_of_tip", { at: progress.at ?? info.birth_height, tip: progress.tip })}
        </p>
      )}
      {progress?.state === "needs_unlock" && (
        <p role="alert" className="notice notice-warn">
          {t("settings.it_found_a_payment_further_on")}
          <Link to="/unlock">{t("settings.unlock_the_wallet")}</Link>
          {t("settings.to_let_it_look_further")}
        </p>
      )}
      {progress?.state === "done" && run && (
        <p role="status">{t("settings.done_the_wallet_looked_window", { count: run.window, tip: progress.tip })}</p>
      )}
    </form>
  );
}

/** The largest label file read (the wallet refuses larger ones too). */
const MAX_LABEL_FILE = 1 << 20;

/** Labels as a file: BIP-329 JSON Lines, made and read in the browser (no upload anywhere else). */
function LabelFiles() {
  const id = useId();
  const client = useQueryClient();
  const announce = useAnnounce();
  const [error, setError] = useState<string | null>(null);
  const [report, setReport] = useState<LabelImport | null>(null);
  // Labels of addresses that are not this wallet's are contacts, offered by name on Send: a file
  // from elsewhere could add "Landlord" for its own address. The service holds them back; they
  // are shown here, and imported only on request.
  const [held, setHeld] = useState<{ text: string; contacts: ContactLabel[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const exportFile = async () => {
    setError(null);
    try {
      const text = await wallet.exportLabels();
      const url = URL.createObjectURL(new Blob([text], { type: "application/jsonl" }));
      const a = document.createElement("a");
      a.href = url;
      a.download = `lataris-labels-${new Date().toISOString().slice(0, 10)}.jsonl`;
      a.click();
      // Later, not at once: WebKit reads the data after the click.
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
      announce(t("settings.labels_exported"));
    } catch (e) {
      setError(errorText(e));
    }
  };
  const importFile = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    setError(null);
    setReport(null);
    setHeld(null);
    if (!file) return;
    if (file.size > MAX_LABEL_FILE) {
      setError(t("settings.that_file_is_larger_than_1"));
      return;
    }
    try {
      const text = await file.text();
      const r = await wallet.importLabels(text);
      setReport(r);
      if (r.held_back.length > 0) setHeld({ text, contacts: r.held_back });
      announce(t("settings.labels_imported"));
      void client.invalidateQueries();
    } catch (err) {
      setError(errorText(err));
    }
  };
  const importContacts = async () => {
    if (!held) return;
    setBusy(true);
    setError(null);
    try {
      setReport(await wallet.importLabels(held.text, true));
      setHeld(null);
      announce(t("settings.contacts_imported"));
      void client.invalidateQueries();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="stack">
      <p>
        {t("settings.labels_of_addresses_transactions_and")}
      </p>
      <div className="actions">
        <button type="button" className="button-secondary" onClick={() => void exportFile()}>
          {t("settings.export_labels")}
        </button>
      </div>
      <Field id={`${id}-file`} label={t("settings.import_a_label_file")} error={error}>
        {(p) => <input {...p} type="file" accept=".jsonl,.json,.txt,application/jsonl,text/plain" onChange={(e) => void importFile(e)} />}
      </Field>
      {report && (
        <p role="status">
          {t("settings.imported", {
            addresses: t("settings.imported_addresses", { count: report.addresses }),
            transactions: t("settings.imported_transactions", { count: report.transactions }),
            outputs: t("settings.imported_outputs", { count: report.outputs }),
          })}{" "}
          {t("settings.coins_frozen_or_unfrozen", { count: report.frozen })}
          {report.contacts > 0 ? ` ${t("settings.contacts_contacts", { count: report.contacts })}` : ""}
          {report.skipped > 0 ? ` ${t("settings.skipped_records_of_other_kinds_skipped", { count: report.skipped })}` : ""}
        </p>
      )}
      {held && (
        <div className="notice notice-warn" role="alert">
          <p>
            {t("settings.the_file_also_labels", { count: held.contacts.length })}
            {t("settings.those_labels_go_into_your")}
          </p>
          <ul className="held-contacts">
            {held.contacts.map((c) => (
              <li key={c.address}>
                <Hash value={c.address} full />:{" "}
                {/* Labels from the file, as shown (displayLabel): a file's text cannot hide or reorder the page's. */}
                {c.label === null ? t("settings.label_removed") : <strong>{displayLabel(c.label) ?? "—"}</strong>}
                {c.current === null ? t("settings.new_contact") : <>{t("settings.now")}{displayLabel(c.current) ?? "—"}”)</>}
              </li>
            ))}
          </ul>
          <div className="actions">
            <button type="button" className="button-secondary" onClick={() => void importContacts()} disabled={busy}>
              {t("settings.import_these_contacts_too")}
            </button>
            <button type="button" className="button-quiet" onClick={() => setHeld(null)} disabled={busy}>
              {t("settings.leave_them_out")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

/** Ask the browser to open `web+lataris:` links with this wallet (protocol.ts). */
function PaymentLinks() {
  const [result, setResult] = useState<Registration | null>(null);
  return (
    <div className="stack-s">
      <p>{t("settings.a_link_that_starts_with_web_lataris")}</p>
      <div className="actions">
        <button type="button" className="button-secondary" onClick={() => setResult(registerPaymentLinks())}>
          {t("settings.open_payment_links_with_this_wallet")}
        </button>
      </div>
      <p className="hint" role="status">
        {result === "asked"
          ? t("settings.your_browser_may_ask_you_to_allow_it")
          : result === "unsupported"
            ? t("settings.this_browser_cannot_open_links_with_a_page")
            : result === "refused"
              ? t("settings.your_browser_refused")
              : ""}
      </p>
    </div>
  );
}

export function SettingsPage() {
  usePageTitle(t("settings.settings"));
  const { signOut } = useSession();
  // A shared wallet has no recovery card, no single-key tools and nothing to look further for: its own sections stand first.
  const shared = isShared(useWalletInfo().data);
  // The offline signer (pages/Signer.tsx) keeps only what concerns its keys: no connection, no payments here.
  if (useMode() === "signer") {
    return (
      <>
        <div className="page-head">
          <h1>{t("settings.settings")}</h1>
        </div>
        <div className="settings-grid">
          <div className="settings-col">
            <Section title={t("settings.recovery_words")}>
              <CheckWords />
              <p>
                <Link to="/recovery-card">{t("settings.print_a_recovery_card")}</Link>{t("settings.to_write_the_words_on_it")}
              </p>
            </Section>
            <SheetsSection />
            <Section title={t("settings.change_password")}>
              <ChangePassword />
            </Section>
            <BiometricSettings />
          </div>
          <div className="settings-col">
            <SignerModeSettings />
            <SignerConnection />
            <NetworkSettings />
            <Section title={t("settings.appearance")}>
              <ThemeSwitch
                legend={t("settings.colour_scheme")}
                hint={t("settings.the_default_follows_your_device")}
                names={{ system: t("settings.follow_my_device"), light: t("settings.light"), dark: t("settings.dark") }}
              />
              <WalletLanguageMenu />
            </Section>
          </div>
        </div>
      </>
    );
  }
  return (
    <>
      <div className="page-head">
        <h1>{t("settings.settings")}</h1>
      </div>
      {/* Plain plates of options, in two columns where there is room: the recovery words and the
          password first, the rarer tools after them. */}
      <div className="settings-grid">
        <div className="settings-col">
          {shared && <SharedSettings />}
          <Section title={t("settings.recovery_words")}>
            <CheckWords />
            {!shared && (
              <p>
                <Link to="/recovery-card">{t("settings.print_a_recovery_card")}</Link>{t("settings.to_write_the_words_on_it")}
              </p>
            )}
          </Section>
          <SheetsSection />
          <Section title={t("settings.change_password")}>
            <ChangePassword />
          </Section>
          <BiometricSettings />
          <SignerModeSettings />
          <NetworkSettings />
          <NetworkConnection />
          <Section title={t("settings.appearance")}>
            <ThemeSwitch
              legend={t("settings.colour_scheme")}
              hint={t("settings.the_default_follows_your_device")}
              names={{ system: t("settings.follow_my_device"), light: t("settings.light"), dark: t("settings.dark") }}
            />
            <WalletLanguageMenu />
          </Section>
          <Section title={t("settings.payment_links")}>
            <PaymentLinks />
          </Section>
          <Section title={t("settings.this_browser")}>
            <p>{t("settings.signing_out_ends_this_browser_s")}</p>
            <div className="actions">
              <button type="button" className="button-secondary" onClick={() => void signOut()}>
                {t("settings.sign_out")}
              </button>
            </div>
          </Section>
        </div>
        <div className="settings-col">
          <Section title={t("settings.labels")}>
            <LabelFiles />
          </Section>
          {!shared && (
            <>
              <Section title={t("settings.look_further_for_payments")}>
                <LookFurther />
              </Section>
              <Section title={t("settings.offline_signing")}>
                <p>
                  <Link to="/transfer">{t("settings.move_a_payment")}</Link>{t("settings.to_or_from_an_offline_signer")}
                </p>
              </Section>
              <Section title={t("settings.messages")}>
                <p>
                  <Link to="/messages">{t("settings.sign_or_verify_a_message")}</Link>{t("settings.with_the_key_of_one_of")}
                </p>
              </Section>
            </>
          )}
        </div>
      </div>
    </>
  );
}
