import { Field, Icon, Panel, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useMemo, useRef, useState } from "react";
import { Link, Navigate } from "react-router";
import { createWalletWith, wallet } from "../api";
import { usePageTitle } from "../layout";
import { useLoaded } from "../wallet";
import { checkNewPassword, errorText, NewPassword, Steps } from "./common";
import { t } from "../i18n/t";

type Step = "password" | "words" | "verify" | "done";

/** Three different positions (0-based), sorted, chosen at random. */
function pick3(): number[] {
  const all = Array.from({ length: 24 }, (_, i) => i);
  const out: number[] = [];
  const r = new Uint32Array(3);
  crypto.getRandomValues(r);
  for (const x of r) out.push(...all.splice(x % all.length, 1));
  return out.sort((a, b) => a - b);
}

export function CreatePage() {
  const loaded = useLoaded() !== undefined;
  const [started, setStarted] = useState(false);
  const [step, setStep] = useState<Step>("password");
  const [words, setWords] = useState<string[]>([]);
  // A recovery passphrase was set: the words alone will not restore this wallet.
  const [withPassphrase, setWithPassphrase] = useState(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const go = (s: Step) => {
    setStep(s);
    // Each step replaces the content: move focus to its heading.
    requestAnimationFrame(() => heading.current?.focus());
  };
  const titles: Record<Step, string> = {
    password: t("create.create_a_wallet"),
    words: t("create.write_down_your_recovery_words"),
    verify: t("create.check_your_recovery_words"),
    done: t("create.your_wallet_is_ready"),
  };
  usePageTitle(titles[step]);
  // A wallet that exists already (and was not just made here) is not created twice.
  if (loaded && !started) return <Navigate to="/" replace />;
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
      {step === "password" && (
        <PasswordStep
          onStart={() => setStarted(true)}
          onCreated={(m, passphrase) => {
            setWords(m.split(" "));
            setWithPassphrase(passphrase);
            go("words");
          }}
        />
      )}
      {step === "words" && <WordsStep words={words} passphrase={withPassphrase} onNext={() => go("verify")} />}
      {step === "verify" && (
        <VerifyStep
          words={words}
          onBack={() => go("words")}
          onDone={() => {
            setWords([]);
            go("done");
          }}
        />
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
            <Link className="button key-tag" to="/receive">
              {t("create.receive_coins")}
            </Link>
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

function PasswordStep({ onStart, onCreated }: { onStart: () => void; onCreated: (mnemonic: string, passphrase: boolean) => void }) {
  const client = useQueryClient();
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  // Advanced: a recovery passphrase, typed twice. Empty (the default) is no passphrase.
  const [phrase, setPhrase] = useState("");
  const [phraseAgain, setPhraseAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = checkNewPassword(pw, again);
  const phraseError = phrase !== phraseAgain ? t("create.the_two_passphrases_are_different") : null;
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (errors.password || errors.confirm || phraseError) return;
    setBusy(true);
    setError(null);
    onStart();
    try {
      const r = phrase ? await createWalletWith(pw, phrase) : await wallet.create(pw);
      onCreated(r.mnemonic, phrase !== "");
      void client.invalidateQueries({ queryKey: ["info"] });
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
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
      <details className="advanced">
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
                type="password"
                autoComplete="off"
                value={phrase}
                onChange={(e) => setPhrase(e.target.value)}
              />
            )}
          </Field>
          <Field id="passphrase-again" label={t("create.type_the_passphrase_again")} error={tried ? phraseError : null}>
            {(p) => (
              <input
                {...p}
                type="password"
                autoComplete="off"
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

function WordsStep({ words, passphrase, onNext }: { words: string[]; passphrase: boolean; onNext: () => void }) {
  const [written, setWritten] = useState(false);
  return (
    <>
      <div className="notice notice-warn">
        <p>
          {t("create.these_24_words_are_your_wallet")}<strong>{t("create.only_now")}</strong>.
        </p>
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

function VerifyStep({ words, onBack, onDone }: { words: string[]; onBack: () => void; onDone: () => void }) {
  const positions = useMemo(pick3, []);
  const [given, setGiven] = useState<string[]>(["", "", ""]);
  const [wrong, setWrong] = useState<boolean[] | null>(null);
  const announce = useAnnounce();
  const submit = (e: FormEvent) => {
    e.preventDefault();
    const w = positions.map((p, i) => (given[i] ?? "").trim().toLowerCase() !== words[p]);
    setWrong(w);
    if (w.some(Boolean)) {
      announce(t("create.some_words_do_not_match_check"));
      return;
    }
    onDone();
  };
  return (
    <form className="form" onSubmit={submit} noValidate>
      <p>{t("create.to_make_sure_your_copy_is")}</p>
      {positions.map((p, i) => (
        <Field key={p} id={`word-${p + 1}`} label={t("create.word_v0", { v0: p + 1 })} error={wrong?.[i] ? t("create.this_is_not_word") + (p + 1) + "." : null}>
          {(props) => (
            <input
              {...props}
              type="text"
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              value={given[i]}
              onChange={(e) => setGiven((g) => g.map((x, j) => (j === i ? e.target.value : x)))}
            />
          )}
        </Field>
      ))}
      <div className="actions">
        <button type="submit" className="key-tag">
          {t("create.check")}
        </button>
        <button type="button" className="button-quiet" onClick={onBack}>
          {t("create.show_the_words_again")}
        </button>
      </div>
    </form>
  );
}
