// Unlock with fingerprint or face (Android app only; src/biometric.ts): the unlock screen's button and Settings'
// section. Outside the app both render nothing.
import { Field, passwordInput, useAnnounce } from "@ltr/ui-kit";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useId, useState } from "react";
import {
  answerText,
  type BiometricAnswer,
  type BiometricStatus,
  biometricBridge,
  needsPasswordText,
  offersUnlock,
  offReasonText,
  promptTexts,
  showsSettings,
} from "../biometric";
import { t } from "../i18n/t";
import { useLoaded } from "../wallet";
import { Section } from "./common";

/** The query of biometric unlock's state; each step's answer replaces it. */
export const BIOMETRIC_QUERY = ["biometric"] as const;

/** The app's calls (null outside the app), the state, and `keep` to store a step's answer. */
function useBiometric() {
  const bridge = biometricBridge();
  const client = useQueryClient();
  const query = useQuery({
    queryKey: BIOMETRIC_QUERY,
    queryFn: async (): Promise<BiometricStatus | null> => (bridge === null ? null : (await bridge.status()).status),
    enabled: bridge !== null,
  });
  const keep = (a: BiometricAnswer) => client.setQueryData(BIOMETRIC_QUERY, a.status);
  return { bridge, status: query.data ?? null, keep };
}

/** What a call that threw (the app, not the wallet service) is told as. */
const thrown = (e: unknown) => t("biometric.the_phone_could_not_do_it", { detail: e instanceof Error ? e.message : String(e) });

/**
 * The unlock screen's part: the fingerprint or face button when it may be used, why the password is needed when
 * it is, and why it turned itself off (dismissable). `onUnlocked` runs after the wallet unlocked for `secs`.
 */
export function BiometricUnlockButton({ secs, onUnlocked }: { secs: number; onUnlocked: () => void }) {
  const { bridge, status, keep } = useBiometric();
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  if (bridge === null || status === null) return null;
  const unlock = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const a = await bridge.unlock(secs, promptTexts("unlock"));
      keep(a);
      if (a.outcome === "done") onUnlocked();
      else setMessage(answerText(a));
    } catch (e) {
      setMessage(thrown(e));
    } finally {
      setBusy(false);
    }
  };
  const dismiss = async () => {
    try {
      keep(await bridge.disable());
    } catch (e) {
      setMessage(thrown(e));
    }
  };
  return (
    <div className="stack-s">
      {status.off_reason !== null && (
        <div className="notice notice-warn" role="alert">
          <p>
            {offReasonText(status.off_reason)} {t("biometric.turn_it_on_again")}
          </p>
          <div className="actions">
            <button type="button" className="button-quiet" onClick={() => void dismiss()}>
              {t("biometric.dismiss")}
            </button>
          </div>
        </div>
      )}
      {status.enabled && status.needs_password !== null && (
        <p className="notice" role="status">
          {needsPasswordText(status.needs_password)}
        </p>
      )}
      {offersUnlock(status) && (
        <>
          <div className="actions">
            <button type="button" className="key-tag" onClick={() => void unlock()} disabled={busy} aria-busy={busy || undefined}>
              {busy ? t("biometric.waiting") : t("biometric.unlock_with_fingerprint_or_face")}
            </button>
          </div>
          <p className="hint">{t("unlock.or_use_the_password")}</p>
        </>
      )}
      {message && (
        <p className="field-error" role="alert">
          {message}
        </p>
      )}
    </div>
  );
}

/**
 * Settings' section: turn it on with the wallet password (offered once the wallet is unlocked with it, on a phone
 * with a strong sensor and a fingerprint or face enrolled), turn it off, and why it turned itself off.
 */
export function BiometricSettings() {
  const { bridge, status, keep } = useBiometric();
  const info = useLoaded();
  const announce = useAnnounce();
  const id = useId();
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  if (bridge === null || status === null || !showsSettings(status)) return null;
  const locked = info === undefined || info.locked;
  const turnOn = async (e: FormEvent) => {
    e.preventDefault();
    if (!password) return;
    setBusy(true);
    setMessage(null);
    try {
      const a = await bridge.enable(password, promptTexts("enable"));
      keep(a);
      if (a.outcome === "done") announce(t("biometric.turned_on"));
      else setMessage(answerText(a));
    } catch (err) {
      setMessage(thrown(err));
    } finally {
      setPassword("");
      setBusy(false);
    }
  };
  const turnOff = async () => {
    setBusy(true);
    setMessage(null);
    try {
      const a = await bridge.disable();
      keep(a);
      if (a.outcome === "done") announce(t("biometric.turned_off"));
      else setMessage(answerText(a));
    } catch (err) {
      setMessage(thrown(err));
    } finally {
      setBusy(false);
    }
  };
  const form = !status.enabled && status.available && !locked;
  return (
    <Section id="biometric" title={t("biometric.unlock_with_fingerprint_or_face")}>
      <div className="stack">
        {status.off_reason !== null && (
          <p className="notice notice-warn" role="alert">
            {offReasonText(status.off_reason)}
          </p>
        )}
        {status.enabled ? (
          <>
            <p role="status">{t("biometric.on")}</p>
            {status.needs_password !== null && <p className="notice">{needsPasswordText(status.needs_password)}</p>}
            <p className="hint">{t("biometric.what_still_needs_the_password")}</p>
            <div className="actions">
              <button type="button" className="button-secondary" onClick={() => void turnOff()} disabled={busy}>
                {t("biometric.turn_off")}
              </button>
            </div>
          </>
        ) : (
          status.available && (
            <>
              <p>{t("biometric.how_it_works")}</p>
              <p className="hint">{t("biometric.what_still_needs_the_password")}</p>
              {locked ? (
                <p>{t("biometric.unlock_first")}</p>
              ) : (
                <form className="form" onSubmit={(e) => void turnOn(e)} noValidate>
                  <Field id={`${id}-pw`} label={t("common.wallet_password")} error={message}>
                    {(p) => (
                      <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />
                    )}
                  </Field>
                  <div className="actions">
                    <button type="submit" className="button-secondary" disabled={busy || !password}>
                      {busy ? t("biometric.waiting") : t("biometric.turn_on")}
                    </button>
                  </div>
                </form>
              )}
            </>
          )
        )}
        {message && !form && (
          <p className="field-error" role="alert">
            {message}
          </p>
        )}
      </div>
    </Section>
  );
}
