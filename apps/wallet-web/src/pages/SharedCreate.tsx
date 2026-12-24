// Create a shared wallet as one of its cosigners (docs/WALLET.md, "Shared wallets"): how many must sign; this device's own
// keys (the words, shown and checked, and its key file); the other cosigners' key files, in any order; the setup's
// fingerprint, which the cosigners compare over a second channel before anything is written; then the wallet, and its
// setup file to save. Nothing is written to the wallet's directory by this device until the last step but the device's
// own keys (`createmultisigkeys`). They wait there: a page closed or reloaded at any step goes on from them with their
// password, and first shows the words again while they were never checked (`multisig_keys_unchecked`).
import { Field, Icon, Panel, passwordInput, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { Link, Navigate } from "react-router";
import { ApiError, type KeyBundle, type SharedSetup, wallet, type WalletInfo } from "../api";
import { usePageTitle } from "../layout";
import { SecretScreen } from "../screen";
import {
  bundleFile,
  CREATE_STEPS,
  type CreateStep,
  defaultThreshold,
  fileKeys,
  fileMegabytes,
  fileRefusal,
  firstKeysPart,
  FRAME_BYTES,
  keyFileName,
  MAX_COSIGNERS,
  mostCosigners,
  pendingCount,
  pendingUnchecked,
  QR_KEYS,
  qrKeys,
  setupFits,
  stepAfter,
  thresholdSentence,
  writeShared,
} from "../shared";
import { useWalletInfo } from "../wallet";
import { checkNewPassword, errorText, NewPassword, Steps } from "./common";
import { VerifyStep } from "./Create";
import { BundleInput, CommandCheck, CompareStep, type CosignerEntry, Fingerprint, KeyFileActions, KeyId, MakingKeysNote, SaveSetup, ShareOfWords, TakenFile } from "./SharedParts";
import { t } from "../i18n/t";

type KeysPart = "form" | "words" | "check" | "file";

/** This device's keys as the page holds them: the file to give to the others, and (a small batch) its frames. */
interface OwnKeys {
  keyId: string;
  /** Keys per chain. */
  count: number;
  text: string;
  value: KeyBundle;
  frames?: string[];
}

export function SharedCreatePage() {
  const info = useWalletInfo().data;
  const client = useQueryClient();
  const announce = useAnnounce();
  const [step, setStep] = useState<CreateStep>("how");
  const [part, setPart] = useState<KeysPart>("form");
  const [n, setN] = useState(3);
  const [m, setM] = useState(2);
  const [own, setOwn] = useState<OwnKeys | null>(null);
  const [words, setWords] = useState<string[]>([]);
  const [password, setPassword] = useState("");
  // The other cosigners' files, in the order they were added: the service puts all the cosigners in one order.
  const [others, setOthers] = useState<Record<number, CosignerEntry>>({});
  const [setup, setSetup] = useState<SharedSetup | null>(null);
  const [compared, setCompared] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  // Set when the wallet is being written: from then on a loaded wallet is this page's own doing.
  const writing = useRef(false);
  // Keys made already, by this page or before it opened, hold a fixed number of addresses.
  const made = own?.count ?? pendingCount(info);
  const most = made === null ? MAX_COSIGNERS : mostCosigners(made);

  const go = (s: CreateStep) => {
    setError(null);
    setStep(s);
    requestAnimationFrame(() => heading.current?.focus());
  };
  const titles: Record<CreateStep, string> = {
    how: t("shared.create_a_shared_wallet"),
    keys: t("shared.your_keys"),
    others: t("shared.the_other_cosigners_keys"),
    compare: t("shared.compare_the_setup"),
    save: t("shared.save_the_setup_file"),
    done: t("shared.your_shared_wallet_is_ready"),
  };
  usePageTitle(titles[step]);

  const places = Array.from({ length: n - 1 }, (_, i) => i);
  // Every cosigner's keys: the others' files as they were added, this device's own last.
  const cosigners = (): unknown[] | null => {
    if (!own) return null;
    const list = places.flatMap((i) => (others[i] ? [others[i].value] : []));
    return list.length === places.length ? [...list, own.value] : null;
  };
  const refusal = (e: unknown): string =>
    (e instanceof ApiError
      ? fileRefusal(
          e.reason,
          e.data?.cosigner,
          places.map((i) => others[i]?.label ?? ""),
        )
      : null) ?? errorText(e);

  // The fingerprint is asked for as soon as the compare step opens: the same call as the last, nothing written.
  const preview = async () => {
    const list = cosigners();
    if (!list) return;
    setSetup(null);
    setCompared(false);
    if (!setupFits(list)) {
      setError(t("shared.files_too_large_together", { n, count: fileKeys(n) }));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      setSetup(await wallet.createMultisig({ threshold: m, cosigners: list, password, dryRun: true }));
    } catch (e) {
      setError(refusal(e));
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    if (step === "compare") void preview();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- once, on entering the step
  }, [step]);

  const create = async () => {
    const list = cosigners();
    if (!list || !setup || !compared || busy) return;
    setBusy(true);
    setError(null);
    writing.current = true;
    try {
      // The fingerprint the cosigners compared: the service writes only the setup it names (`setup_id_needed`).
      await writeShared(wallet, { threshold: m, cosigners: list, password, preview: setup, compared });
    } catch (e) {
      writing.current = false;
      setError(refusal(e));
      setBusy(false);
      return;
    }
    setPassword("");
    setOthers({});
    setBusy(false);
    go(stepAfter("compare"));
    announce(t("shared.the_shared_wallet_is_made"));
    void client.invalidateQueries();
  };

  // A wallet already loaded (and not made here just now) is not made twice.
  if (info?.loaded === true && !writing.current && step !== "done") return <Navigate to="/" replace />;

  return (
    <div className="stack create shared-create">
      <div className="page-head flow-head">
        <h1 ref={heading} tabIndex={-1}>
          {titles[step]}
        </h1>
        <Steps
          label={t("common.steps")}
          steps={[t("shared.step_how"), t("shared.step_keys"), t("shared.step_others"), t("shared.step_compare"), t("shared.step_setup_file")]}
          current={CREATE_STEPS.indexOf(step)}
        />
      </div>
      <div className="flow">
        <Panel className="flow-plate stack-s">
          {step === "how" && (
            <HowStep
              n={Math.min(n, most)}
              m={Math.min(m, n, most)}
              most={most}
              onNext={(nn, mm) => {
                setN(nn);
                setM(mm);
                go(stepAfter("how"));
              }}
            />
          )}
          {step === "keys" && (
            <SecretScreen>
              {part === "form" || own === null ? (
                <KeysForm
                  n={n}
                  pending={own === null ? pendingCount(info) : null}
                  unchecked={pendingUnchecked(info)}
                  onMade={(k, w, pw) => {
                    setOwn(k);
                    setWords(w);
                    setPassword(pw);
                    setPart(firstKeysPart(w));
                  }}
                  onBack={() => go("how")}
                />
              ) : part === "words" ? (
                <WordsPart words={words} onNext={() => setPart("check")} />
              ) : part === "check" ? (
                <VerifyStep
                  words={words}
                  password={password}
                  onBack={() => setPart("words")}
                  onDone={async () => {
                    // Checked: the service's record is gone, and the words leave this page's memory.
                    await client.cancelQueries({ queryKey: ["info"] });
                    client.setQueryData<WalletInfo>(["info"], (old) => (old?.loaded === false ? { ...old, multisig_keys_unchecked: false } : old));
                    void client.invalidateQueries({ queryKey: ["info"] });
                    setWords([]);
                    setPart("file");
                  }}
                />
              ) : (
                <FilePart own={own} onBack={() => go("how")} onNext={() => go(stepAfter("keys"))} />
              )}
            </SecretScreen>
          )}
          {step === "others" && own && (
            <OthersStep
              places={places}
              others={others}
              onEntry={(i, e) => setOthers({ ...others, [i]: e })}
              onRemove={(i) => {
                const rest = { ...others };
                delete rest[i];
                setOthers(rest);
              }}
              onBack={() => go("keys")}
              onNext={() => go(stepAfter("others"))}
            />
          )}
          {step === "compare" && (
            <CompareStep
              setup={setup}
              busy={busy}
              error={error}
              compared={compared}
              note={t("shared.cosigners_listed_by_key_id")}
              action={t("shared.create_the_shared_wallet")}
              onCompared={setCompared}
              onBack={() => go("others")}
              onRetry={() => void preview()}
              onAction={() => void create()}
            />
          )}
          {step === "save" && <SaveSetup action={t("create.continue")} {...(setup ? { id: setup.setup_id } : {})} onSaved={() => go(stepAfter("save"))} />}
          {step === "done" && <DoneStep setup={setup} />}
        </Panel>
      </div>
    </div>
  );
}

/** (a) How many cosigners, how many must sign. `most`: how many cosigners the keys already made are enough for. */
export function HowStep({ n: first, m: firstM, most, onNext }: { n: number; m: number; most: number; onNext: (n: number, m: number) => void }) {
  const [n, setN] = useState(first);
  const [m, setM] = useState(firstM);
  const counts = Array.from({ length: most - 1 }, (_, i) => i + 2);
  return (
    <form
      className="form"
      onSubmit={(e) => {
        e.preventDefault();
        onNext(n, m);
      }}
    >
      <p>{t("shared.what_a_shared_wallet_is")}</p>
      <Field
        id="shared-n"
        label={t("shared.how_many_cosigners")}
        hint={
          <>
            {t("shared.each_cosigner_is_one_device")}
            {most < MAX_COSIGNERS && <> {t("shared.keys_made_for_up_to", { n: most })}</>}
          </>
        }
      >
        {(p) => (
          <select
            {...p}
            value={n}
            onChange={(e) => {
              const nn = Number(e.target.value);
              setN(nn);
              setM(defaultThreshold(nn));
            }}
          >
            {counts.map((c) => (
              <option key={c} value={c}>
                {c}
              </option>
            ))}
          </select>
        )}
      </Field>
      <Field id="shared-m" label={t("shared.how_many_must_sign")}>
        {(p) => (
          <select {...p} value={m} onChange={(e) => setM(Number(e.target.value))}>
            {Array.from({ length: n }, (_, i) => i + 1).map((c) => (
              <option key={c} value={c}>
                {t("shared.m_of_n", { m: c, n })}
              </option>
            ))}
          </select>
        )}
      </Field>
      <p className={`notice ${m === n || m === 1 ? "notice-warn" : "final-note"}`} role="status">
        <Icon name="lock" size={20} />
        <span>{thresholdSentence(m, n)}</span>
      </p>
      <p className="hint">{t("shared.every_cosigner_makes_this_on_their_device")}</p>
      <div className="actions">
        <button type="submit" className="key-tag">
          {t("create.continue")}
        </button>
      </div>
    </form>
  );
}

/**
 * (b) This device's keys: made here, or (`pending`: their keys per chain) made before and opened with their password.
 * Words that were never checked (`unchecked`) come back with them, to be shown again.
 */
export function KeysForm({
  n,
  pending,
  unchecked,
  onMade,
  onBack,
}: {
  n: number;
  pending: number | null;
  unchecked: boolean;
  onMade: (k: OwnKeys, words: string[], password: string) => void;
  onBack: () => void;
}) {
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [qr, setQr] = useState(false);
  const [tried, setTried] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const errors = pending !== null ? { password: pw ? null : t("common.enter_the_password"), confirm: null } : checkNewPassword(pw, again);
  const file = fileKeys(n);
  const sizes = [
    { qr: false, title: t("shared.keys_file_only", { count: file }), note: t("shared.keys_file_only_note", { size: fileMegabytes(file) }) },
    { qr: true, title: t("shared.keys_file_and_qr", { count: QR_KEYS }), note: t("shared.keys_file_and_qr_note") },
  ];
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (errors.password || errors.confirm || busy) return;
    setBusy(true);
    setError(null);
    try {
      if (pending !== null) {
        const words = unchecked ? (await wallet.revealMnemonic(pw)).mnemonic.split(" ") : [];
        const { frames, key_id: keyId, ...rest } = await wallet.exportMultisigKeys({ password: pw, ...(qrKeys(pending) ? { frameBytes: FRAME_BYTES } : {}) });
        const value: KeyBundle = { ...rest, key_id: keyId };
        onMade({ keyId, count: pending, text: bundleFile(value, keyId), value, ...(frames ? { frames } : {}) }, words, pw);
      } else {
        const count = qr ? QR_KEYS : file;
        const r = await wallet.createMultisigKeys(pw, count, qr ? FRAME_BYTES : undefined);
        const value: KeyBundle = { ...r.bundle, key_id: r.key_id };
        onMade({ keyId: r.key_id, count, text: bundleFile(value, r.key_id), value, ...(r.frames ? { frames: r.frames } : {}) }, r.mnemonic.split(" "), pw);
      }
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <p>{pending !== null ? t("shared.your_keys_are_made_already") : t("shared.this_device_makes_its_own_keys")}</p>
      {pending !== null && unchecked && <p className="notice notice-warn">{t("shared.words_wait")}</p>}
      {pending !== null ? (
        <Field id="shared-password" label={t("settings.wallet_password")} error={tried ? errors.password : null}>
          {(p) => <input {...p} {...passwordInput("current-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />}
        </Field>
      ) : (
        <>
          <NewPassword value={pw} confirm={again} onChange={setPw} onConfirm={setAgain} errors={tried ? errors : {}} />
          <fieldset>
            <legend>{t("shared.how_many_keys")}</legend>
            <div className="choices">
              {sizes.map((s) => (
                <label className="choice" key={String(s.qr)}>
                  <input type="radio" name="shared-size" value={s.qr ? "qr" : "file"} checked={qr === s.qr} onChange={() => setQr(s.qr)} />
                  <span>
                    {s.title}
                    <small>{s.note}</small>
                  </span>
                </label>
              ))}
            </div>
          </fieldset>
        </>
      )}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {busy && <MakingKeysNote />}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy} aria-busy={busy || undefined}>
          {pending !== null ? (unchecked ? t("create.show_the_words_again") : t("create.continue")) : busy ? t("shared.making_your_keys") : t("shared.make_my_keys")}
        </button>
        {!busy && (
          <button type="button" className="button-quiet" onClick={onBack}>
            {t("shared.back")}
          </button>
        )}
      </div>
    </form>
  );
}

function WordsPart({ words, onNext }: { words: string[]; onNext: () => void }) {
  const [written, setWritten] = useState(false);
  return (
    <>
      <div className="notice notice-warn">
        <ShareOfWords />
      </div>
      <ol className="words" aria-label={t("create.recovery_words_in_order")}>
        {words.map((w, i) => (
          <li key={i}>{w}</li>
        ))}
      </ol>
      <label className="check">
        <input type="checkbox" checked={written} onChange={(e) => setWritten(e.target.checked)} />
        <span>{t("create.i_have_written_down_all_24")}</span>
      </label>
      <div className="actions">
        <button type="button" className="key-tag" disabled={!written} onClick={onNext}>
          {t("create.continue")}
        </button>
      </div>
    </>
  );
}

function FilePart({ own, onBack, onNext }: { own: OwnKeys; onBack: () => void; onNext: () => void }) {
  return (
    <div className="stack-s">
      <p>{t("shared.give_your_key_file_to_the_other_cosigners")}</p>
      <p className="hint">
        {t("shared.key_id")} <KeyId id={own.keyId} />
      </p>
      <KeyFileActions name={keyFileName(own.keyId)} text={own.text} {...(own.frames ? { frames: own.frames } : {})} />
      <p className="hint">{t("shared.the_key_file_holds_only_public_keys")}</p>
      <div className="actions">
        <button type="button" className="key-tag" onClick={onNext}>
          {t("create.continue")}
        </button>
        <button type="button" className="button-quiet" onClick={onBack}>
          {t("shared.back")}
        </button>
      </div>
    </div>
  );
}

/** (c) The other cosigners' key files, in any order. */
export function OthersStep({
  places,
  others,
  onEntry,
  onRemove,
  onBack,
  onNext,
}: {
  places: number[];
  others: Record<number, CosignerEntry>;
  onEntry: (place: number, e: CosignerEntry) => void;
  onRemove: (place: number) => void;
  onBack: () => void;
  onNext: () => void;
}) {
  return (
    <div className="stack-s">
      <p>{t("shared.add_the_other_key_files")}</p>
      <ol className="cosigner-slots">
        {places.map((i) => {
          const e = others[i];
          return (
            <li key={i}>
              <h3>{t("shared.key_file_n_of_total", { n: i + 1, total: places.length })}</h3>
              {e ? (
                <TakenFile entry={e} onRemove={() => onRemove(i)} />
              ) : (
                <BundleInput
                  onEntry={(x) => {
                    onEntry(i, x);
                    return null;
                  }}
                />
              )}
            </li>
          );
        })}
      </ol>
      <div className="actions">
        <button type="button" className="key-tag" disabled={!places.every((i) => others[i] !== undefined)} onClick={onNext}>
          {t("shared.compare_the_setup")}
        </button>
        <button type="button" className="button-quiet" onClick={onBack}>
          {t("shared.back")}
        </button>
      </div>
    </div>
  );
}

/** (f) Made, and its setup file saved: the fingerprint once more, and the check on the command line. */
function DoneStep({ setup }: { setup: SharedSetup | null }) {
  return (
    <div className="stack-s">
      <p className="notice final-note">
        <Icon name="lock" size={20} />
        <span>{t("shared.the_wallet_is_locked")}</span>
      </p>
      {setup && <Fingerprint id={setup.setup_id} label={t("shared.fingerprint")} />}
      <CommandCheck />
      <div className="actions">
        <Link className="button button-secondary" to="/receive">
          {t("create.receive_coins")}
        </Link>
        <Link className="button button-quiet" to="/">
          {t("create.go_to_the_overview")}
        </Link>
      </div>
    </div>
  );
}
