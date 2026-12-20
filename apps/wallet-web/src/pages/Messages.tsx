import { CopyButton, Field, passwordInput, useAnnounce } from "@ltr/ui-kit";
import { type FormEvent, useId, useState } from "react";
import { ApiError, wallet } from "../api";
import { MAX_MESSAGE_BYTES, messageBytes } from "../health";
import { usePageTitle } from "../layout";
import { useLoaded } from "../wallet";
import { errorText, Section } from "./common";
import { t } from "../i18n/t";

function tooLong(text: string): string | null {
  const n = messageBytes(text);
  return n > MAX_MESSAGE_BYTES ? t("messages.the_message_is_n_bytes_at", { count: n, MAX_MESSAGE_BYTES }) : null;
}

/** Sign with the key of one of this wallet's addresses (SPEC [WAL-11]). */
function SignMessage({ locked }: { locked: boolean }) {
  const id = useId();
  const announce = useAnnounce();
  const [address, setAddress] = useState("");
  const [message, setMessage] = useState("");
  const [password, setPassword] = useState("");
  const [signature, setSignature] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setSignature(null);
    const long = tooLong(message);
    if (long) {
      setError(long);
      return;
    }
    setBusy(true);
    // A locked wallet is unlocked for this one signature only, and locked again.
    const unlockHere = locked;
    try {
      if (unlockHere) await wallet.unlock(password, 60);
      setSignature(await wallet.signMessage(address.trim(), message));
      announce(t("messages.message_signed"));
    } catch (err) {
      setError(errorText(err));
    } finally {
      if (unlockHere) await wallet.lock().catch(() => undefined);
      setPassword("");
      setBusy(false);
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <Field id={`${id}-addr`} label={t("messages.your_address")} hint={t("messages.one_of_this_wallet_s_addresses")}>
        {(p) => (
          <input
            {...p}
            autoComplete="off"
            spellCheck={false}
            value={address}
            onChange={(e) => setAddress(e.target.value)}
          />
        )}
      </Field>
      <Field id={`${id}-msg`} label={t("messages.message")} hint={t("messages.signed_exactly_as_written_every_space")}>
        {(p) => <textarea {...p} rows={5} value={message} onChange={(e) => setMessage(e.target.value)} />}
      </Field>
      {locked && (
        <Field id={`${id}-pw`} label={t("messages.wallet_password")} hint={t("messages.the_wallet_is_unlocked_for_this")}>
          {(p) => (
            <input
              {...p}
              {...passwordInput("current-password")}
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
            />
          )}
        </Field>
      )}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="submit" className="key-tag" disabled={busy || !address.trim() || (locked && !password)}>
          {busy ? t("messages.signing") : t("messages.sign")}
        </button>
      </div>
      {signature && (
        <div className="stack" role="status">
          <p>{t("messages.signature")}{signature.length}{t("messages.characters")}</p>
          <textarea readOnly rows={4} value={signature} aria-label={t("messages.signature_2")} className="mono" />
          <div className="actions">
            <CopyButton text={signature} label={t("messages.copy_the_signature")} />
          </div>
        </div>
      )}
    </form>
  );
}

/** Check a signature: needs no key, and works for any address of this network. */
function VerifyMessage() {
  const id = useId();
  const [address, setAddress] = useState("");
  const [message, setMessage] = useState("");
  const [signature, setSignature] = useState("");
  const [result, setResult] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setResult(null);
    try {
      setResult(await wallet.verifyMessage(address.trim(), signature.trim(), message));
    } catch (err) {
      setError(err instanceof ApiError ? t("messages.not_a_signature_this_wallet_can", { message: err.message }) : errorText(err));
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <Field id={`${id}-addr`} label={t("messages.address")}>
        {(p) => (
          <input {...p} autoComplete="off" spellCheck={false} value={address} onChange={(e) => setAddress(e.target.value)} />
        )}
      </Field>
      <Field id={`${id}-msg`} label={t("messages.message")} hint={t("messages.exactly_as_it_was_signed")}>
        {(p) => <textarea {...p} rows={5} value={message} onChange={(e) => setMessage(e.target.value)} />}
      </Field>
      <Field id={`${id}-sig`} label={t("messages.signature_2")}>
        {(p) => (
          <textarea
            {...p}
            rows={4}
            spellCheck={false}
            className="mono"
            value={signature}
            onChange={(e) => setSignature(e.target.value)}
          />
        )}
      </Field>
      <div className="actions">
        <button type="submit" className="button-secondary" disabled={!address.trim() || !signature.trim()}>
          {t("messages.verify")}
        </button>
      </div>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {result === true && (
        <p role="status" className="notice notice-ok">
          {t("messages.valid_the_key_of_this_address")}
        </p>
      )}
      {result === false && (
        <p role="alert" className="notice notice-warn">
          {t("messages.not_valid_this_signature_is_not")}
        </p>
      )}
    </form>
  );
}

export function MessagesPage() {
  usePageTitle(t("messages.sign_and_verify_messages"));
  const info = useLoaded();
  if (!info) return null;
  return (
    <>
      <div className="page-head">
        <h1>{t("messages.sign_and_verify_messages")}</h1>
      </div>
      <div className="stack plates">
        <Section title={t("messages.sign_a_message")} note={info.kind === "hd" ? t("messages.shows_that_whoever_holds_this_wallet") : undefined}>
          {info.kind === "hd" ? (
            <SignMessage locked={info.locked} />
          ) : (
            <p>{t("messages.a_watch_only_wallet_has_no")}</p>
          )}
        </Section>
        <Section title={t("messages.verify_a_message")}>
          <VerifyMessage />
        </Section>
      </div>
    </>
  );
}
