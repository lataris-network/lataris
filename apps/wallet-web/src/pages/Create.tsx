import { Field, Icon, Panel, passwordInput, secretInput, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useCallback, useEffect, useRef, useState } from "react";
import { Link, Navigate } from "react-router";
import { createWalletWith, type RecoveryCard, type WalletInfo, wallet } from "../api";
import { created, creationFailed, type CreateStep, getFlow, setFlow, startCreating, useCreateFlow, wordsChecked, wordsUnchecked } from "../backup";
import { usePageTitle } from "../layout";
import { SecretScreen, useSecretScreen } from "../screen";
import { useMode } from "../signer";
import { isShared } from "../shared";
import { ShareOfWords } from "./SharedParts";
import { useWalletInfo } from "../wallet";
import { checkNewPassword, errorText, NewPassword, Steps } from "./common";
import { SheetsOffer } from "./SheetParts";
import { type MadeSheets, SheetsMaker } from "./SheetsMaker";
import { problemOf, SheetsEntry } from "./SheetsEntry";
import { t } from "../i18n/t";

/**
 * Create a wallet: password, the recovery words, their check, ready. From `createwallet` until the words are
 * checked the shell holds every route on this page (App.tsx, backup.ts): nothing in it leads away. A creation cut
 * short before the check (a reload, a change of language, the app closed) comes back here as the same flow from its
 * first step: the wallet password, the same words again, their check; then the wallet is used.
 */
export function CreatePage() {
  const info = useWalletInfo().data;
  const loaded = info?.loaded === true;
  // A new wallet whose words were never checked, and no flow in this page's memory: the flow starts again.
  const resume = wordsUnchecked(info);
  // A shared wallet has a cosigner's 24 words, which are not split here.
  const shared = isShared(info);
  const client = useQueryClient();
  const flow = useCreateFlow();
  const step: CreateStep = flow?.step ?? "password";
  const resumed = flow?.resumed ?? (resume && !flow);
  const words = flow?.words ?? [];
  // A recovery passphrase was set: the words alone will not restore this wallet.
  const withPassphrase = flow?.passphrase ?? false;
  // The Android app as an offline signer (signer.ts): the ready step leads to its export, not to Receive.
  const signer = useMode() === "signer";
  const heading = useRef<HTMLHeadingElement>(null);
  // The optional second backup, sheets (docs/WALLET.md, "Split recovery words"): whether its screen is open, and what
  // was made (never the words of a sheet: they are dropped as soon as the last is written).
  const [splitting, setSplitting] = useState(false);
  const [made, setMade] = useState<MadeSheets | null>(null);
  const card = useQuery({
    queryKey: ["recovery-card"],
    queryFn: wallet.recoveryCard,
    enabled: splitting,
    staleTime: Number.POSITIVE_INFINITY,
    refetchOnWindowFocus: false,
  });
  const go = (s: CreateStep) => {
    const f = getFlow();
    if (f) setFlow({ ...f, step: s });
    // Each step replaces the content: move focus to its heading.
    requestAnimationFrame(() => heading.current?.focus());
  };
  // Leaving the finished flow forgets it.
  useEffect(
    () => () => {
      if (getFlow()?.step === "done") setFlow(null);
    },
    [],
  );
  const titles: Record<CreateStep, string> = {
    password: resumed ? t("create.write_down_your_recovery_words") : t("create.create_a_wallet"),
    words: t("create.write_down_your_recovery_words"),
    verify: made ? t("sheets.check_your_sheets") : t("create.check_your_recovery_words"),
    done: t("create.your_wallet_is_ready"),
  };
  usePageTitle(titles[step]);
  // A wallet that exists already (and was not just made here, nor left unchecked) is not created twice.
  if (loaded && !flow && !resume) return <Navigate to="/" replace />;
  return (
    <div className="stack create">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {titles[step]}
        </h1>
        <Steps
          label={t("common.steps")}
          steps={[t("create.step_password"), t("create.step_words"), t("create.step_check"), t("create.step_ready")]}
          current={["password", "words", "verify", "done"].indexOf(step)}
        />
      </div>
      <div className="flow">
      <Panel className="flow-plate stack-s">
      {step === "password" &&
        (resumed ? <RevealStep onRevealed={() => go("words")} /> : <PasswordStep onCreated={() => go("words")} />)}
      {/* The words and their check are secret screens (no screenshot in the app). */}
      {step === "words" && (
        <SecretScreen>
          {splitting ? (
            <SheetsMaker
              make={async (threshold, count) => {
                const r = await wallet.splitRecoveryWords(flow?.password ?? "", threshold, count);
                return { sheets: r.sheets, passphrase: r.has_passphrase };
              }}
              fail={errorText}
              network={info?.network ?? ""}
              address={(card.data as RecoveryCard | undefined)?.self_test_address ?? null}
              replacing={made !== null}
              onDone={(m) => {
                setMade(m);
                setSplitting(false);
                go("verify");
              }}
              onBack={() => setSplitting(false)}
            />
          ) : (
            <WordsStep
              words={words}
              passphrase={withPassphrase}
              again={resumed}
              made={made}
              shared={shared}
              {...(shared ? {} : { onSplit: () => setSplitting(true) })}
              onNext={() => go("verify")}
            />
          )}
        </SecretScreen>
      )}
      {step === "verify" && (
        <SecretScreen>
          <Verify
            words={words}
            password={flow?.password ?? ""}
            made={made}
            onBack={() => go("words")}
            onDone={async () => {
              setMade(null);
              // Checked: the wallet's record is gone (the shell's hold with it; a poll asked before the check must
              // not bring it back), the words and the password leave this page's memory, and the wallet may be used.
              await client.cancelQueries({ queryKey: ["info"] });
              client.setQueryData<WalletInfo>(["info"], (old) => (old?.loaded ? { ...old, words_unchecked: false } : old));
              void client.invalidateQueries({ queryKey: ["info"] });
              void client.invalidateQueries({ queryKey: ["health"] });
              wordsChecked();
              requestAnimationFrame(() => heading.current?.focus());
            }}
          />
        </SecretScreen>
      )}
      {step === "done" && (
        <>
          <p className="notice final-note">
            <Icon name="lock" size={20} />
            <span>
              {t("create.the_wallet_is")}<strong>{t("create.locked")}</strong>{t("create.it_can_receive_coins_and_show")}
            </span>
          </p>
          <div className="actions">
            {signer ? (
              // An offline signer has no Receive page: its next step is the export a computer reads.
              <Link className="button key-tag" to="/signer/export">
                {t("signer.show_the_export")}
              </Link>
            ) : (
              <Link className="button key-tag" to="/receive">
                {t("create.receive_coins")}
              </Link>
            )}
            <Link className="button button-quiet" to="/">
              {t("create.go_to_the_overview")}
            </Link>
          </div>
        </>
      )}
      </Panel>
      </div>
    </div>
  );
}

export function PasswordStep({ onCreated }: { onCreated: () => void }) {
  const client = useQueryClient();
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  // Advanced: a recovery passphrase, typed twice. Empty (the default) is no passphrase.
  const [phrase, setPhrase] = useState("");
  const [phraseAgain, setPhraseAgain] = useState("");
  // A recovery passphrase is secret: no screenshot in the app while its fields are open or hold one.
  const [advanced, setAdvanced] = useState(false);
  useSecretScreen(advanced || phrase !== "" || phraseAgain !== "");
  const [tried, setTried] = useState(false);
  const busy = useCreateFlow()?.creating === true;
  const [error, setError] = useState<string | null>(null);
  const errors = checkNewPassword(pw, again);
  const phraseError = phrase !== phraseAgain ? t("create.the_two_passphrases_are_different") : null;
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (errors.password || errors.confirm || phraseError || busy) return;
    setError(null);
    startCreating();
    try {
      const r = phrase ? await createWalletWith(pw, phrase) : await wallet.create(pw);
      created(r.mnemonic, phrase !== "", pw);
      onCreated();
      void client.invalidateQueries({ queryKey: ["info"] });
    } catch (err) {
      creationFailed();
      setError(errorText(err));
    }
  };
  return (
    <form className="form" onSubmit={submit} noValidate>
      <NewPassword
        value={pw}
        confirm={again}
        onChange={setPw}
        onConfirm={setAgain}
        errors={tried ? errors : {}}
      />
      <details className="advanced" onToggle={(e) => setAdvanced(e.currentTarget.open)}>
        <summary>
          <Icon name="disclosure" size={18} />
          {t("create.advanced_recovery_passphrase")}
        </summary>
        <div className="stack-s">
          <p className="notice notice-warn">
            <span>
              <strong>{t("create.most_people_should_leave_this_empty")}</strong> {t("create.a_passphrase_is_added_to_your_24_words")}
            </span>
          </p>
          <Field id="passphrase" label={t("create.recovery_passphrase_optional")}>
            {(p) => (
              <input
                {...p}
                {...secretInput}
                type="password"
                value={phrase}
                onChange={(e) => setPhrase(e.target.value)}
              />
            )}
          </Field>
          <Field id="passphrase-again" label={t("create.type_the_passphrase_again")} error={tried ? phraseError : null}>
            {(p) => (
              <input
                {...p}
                {...secretInput}
                type="password"
                value={phraseAgain}
                onChange={(e) => setPhraseAgain(e.target.value)}
              />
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
          {busy ? t("create.creating_this_takes_a_few_seconds") : t("create.create_the_wallet")}
        </button>
      </div>
    </form>
  );
}

/**
 * The first step of a creation cut short (`resumed`): the wallet password, then the same words again
 * (`revealmnemonic`, which the service answers a browser session only until the words are first checked, R-11).
 */
export function RevealStep({ onRevealed }: { onRevealed: () => void }) {
  const [pw, setPw] = useState("");
  const busy = useCreateFlow()?.creating === true;
  const [error, setError] = useState<string | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!pw || busy) return;
    setError(null);
    startCreating(true);
    try {
      const r = await wallet.revealMnemonic(pw);
      created(r.mnemonic, r.has_passphrase, pw);
      onRevealed();
    } catch (err) {
      creationFailed();
      setPw("");
      setError(errorText(err));
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <div className="notice notice-warn">
        <p>{t("health.your_paper_copy_of_the_recovery")}</p>
      </div>
      <Field id="reveal-password" label={t("settings.wallet_password")} error={error}>
        {(p) => (
          <input {...p} {...passwordInput("current-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />
        )}
      </Field>
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy || !pw} aria-busy={busy || undefined}>
          {t("create.show_the_words_again")}
        </button>
      </div>
    </form>
  );
}

/** The recovery words, to write down; `again`: shown again after a creation cut short (not "only now"). */
function WordsStep({
  words,
  passphrase,
  again,
  made,
  shared = false,
  onSplit,
  onNext,
}: {
  words: string[];
  passphrase: boolean;
  again: boolean;
  /** Sheets were made for this wallet: they are checked next, in place of three of the words. */
  made: MadeSheets | null;
  /** The words are a cosigner's, of a shared wallet. */
  shared?: boolean;
  /** Split the words into sheets as a second backup (absent where they cannot be split). */
  onSplit?: () => void;
  onNext: () => void;
}) {
  const [written, setWritten] = useState(false);
  return (
    <>
      <div className="notice notice-warn">
        {shared ? (
          <ShareOfWords />
        ) : again ? (
          <p>{t("recoverycard.write_each_word_by_hand_in")}</p>
        ) : (
          <p>
            {t("create.these_24_words_are_your_wallet")}<strong>{t("create.only_now")}</strong>.
          </p>
        )}
      </div>
      {passphrase && (
        <div className="notice notice-warn">
          <p>
            <strong>{t("create.you_set_a_passphrase")}</strong> {t("create.it_is_not_one_of_these_words")}
          </p>
        </div>
      )}
      {/* Each word in its own numbered recessed slot (the kit's .words). */}
      <ol className="words" aria-label={t("create.recovery_words_in_order")}>
        {words.map((w, i) => (
          <li key={i}>{w}</li>
        ))}
      </ol>
      {onSplit && <SheetsOffer made={made} onSplit={onSplit} />}
      <label className="check">
        <input type="checkbox" checked={written} onChange={(e) => setWritten(e.target.checked)} />
        <span>{passphrase ? t("create.i_have_written_down_all_24_and_the_passphrase") : t("create.i_have_written_down_all_24")}</span>
      </label>
      <div className="actions">
        <button type="button" className="key-tag" disabled={!written} onClick={onNext}>
          {t("create.continue")}
        </button>
      </div>
    </>
  );
}

/** The word fields of the check: one text field for each word asked (`positions`, 0-based). Words are typed here, so each
 * field is `secretInput` (src/secretfields.test.ts renders it). */
export function QuizWords({
  positions,
  given,
  wrong,
  onGiven,
}: {
  positions: number[];
  given: string[];
  wrong: boolean[] | null;
  onGiven: (i: number, value: string) => void;
}) {
  return (
    <>
      {positions.map((p, i) => (
        <Field key={p} id={`word-${p + 1}`} label={t("create.word_v0", { v0: p + 1 })} error={wrong?.[i] ? t("create.this_is_not_word") + (p + 1) + "." : null}>
          {(props) => <input {...props} {...secretInput} type="text" value={given[i]} onChange={(e) => onGiven(i, e.target.value)} />}
        </Field>
      ))}
    </>
  );
}

/**
 * The check once sheets were made: any `needed` of them typed in full, one at a time (`checkrecoverysheets`, with the
 * wallet password the flow holds), in place of three of the 24 words. A pass removes the wallet's record of a backup
 * never checked, as the words' check does. A sheet that is wrong is named by its position.
 */
function SheetsCheck({ made, password, onBack, onDone }: { made: MadeSheets; password: string; onBack: () => void; onDone: () => Promise<void> }) {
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
  return (
    <div className="stack-s">
      <p>{t("sheets.to_make_sure_your_paper_is_right", { threshold: made.threshold })}</p>
      <SheetsEntry needed={made.threshold} run={run} onFinished={onDone} lastLabel={t("sheets.check_the_sheets")} />
      <div className="actions">
        <button type="button" className="button-quiet" onClick={onBack}>
          {t("sheets.back_to_the_24_words")}
        </button>
      </div>
    </div>
  );
}

/** The check of a new wallet's backup: its sheets when they were made, else three of its words. */
function Verify({
  words,
  password,
  made,
  onBack,
  onDone,
}: {
  words: string[];
  password: string;
  made: MadeSheets | null;
  onBack: () => void;
  onDone: () => Promise<void>;
}) {
  return made ? <SheetsCheck made={made} password={password} onBack={onBack} onDone={onDone} /> : <VerifyStep words={words} password={password} onBack={onBack} onDone={onDone} />;
}

/**
 * The check of the words: the wallet picks three positions (`getrecoverychallenge`) and, once the three typed here
 * match the words shown, says whether they match (`checkrecoverywords`, with the wallet password), which removes its
 * record of words never checked. A mismatch is shown here without using up the wallet's question. The words of a
 * device's own keys for a shared wallet are checked the same way before that wallet exists (SharedCreate.tsx).
 */
export function VerifyStep({ words, password, onBack, onDone }: { words: string[]; password: string; onBack: () => void; onDone: () => Promise<void> }) {
  // 0-based positions, from the wallet; null while asked.
  const [positions, setPositions] = useState<number[] | null>(null);
  const [given, setGiven] = useState<string[]>(["", "", ""]);
  const [wrong, setWrong] = useState<boolean[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const announce = useAnnounce();
  const ask = useCallback(async () => {
    try {
      const c = await wallet.recoveryChallenge();
      setPositions(c.positions.map((p) => p - 1));
      setGiven(c.positions.map(() => ""));
    } catch (err) {
      setError(errorText(err));
    }
  }, []);
  useEffect(() => {
    void ask();
  }, [ask]);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!positions || busy) return;
    const typed = given.map((g) => g.trim().toLowerCase());
    const w = positions.map((p, i) => typed[i] !== words[p]);
    setWrong(w);
    if (w.some(Boolean)) {
      announce(t("create.some_words_do_not_match_check"));
      return;
    }
    setError(null);
    setBusy(true);
    try {
      const r = await wallet.checkRecoveryWords(password, typed);
      if (r.correct) {
        await onDone();
        return;
      }
      setWrong(positions.map(() => true));
      announce(t("create.some_words_do_not_match_check"));
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
    // One answer per question: the next try is asked other words.
    setPositions(null);
    void ask();
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <p>{t("create.to_make_sure_your_copy_is")}</p>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <QuizWords positions={positions ?? []} given={given} wrong={wrong} onGiven={(i, v) => setGiven((g) => g.map((x, j) => (j === i ? v : x)))} />
      <div className="actions">
        <button type="submit" className="key-tag" disabled={!positions || busy} aria-busy={busy || undefined}>
          {t("create.check")}
        </button>
        <button type="button" className="button-quiet" onClick={onBack}>
          {t("create.show_the_words_again")}
        </button>
      </div>
    </form>
  );
}
