// Unlock (wallet-unlock comp): one password field and one key tag. From `closed` it opens the wallet;
// from `view` (route /unlock) it allows signing. After too many wrong passwords the wait counts down here.

import { Field, passwordInput } from "@ltr/ui-kit";
import { type FormEvent, useEffect, useId, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router";
import { t } from "../../i18n/t";
import { useBrowserTitle, vaultErrorText } from "../BrowserLayout";
import { useVault, VaultCode, VaultError } from "../vault";

export function VaultUnlock() {
  useBrowserTitle(t("vaultunlock.unlock"));
  const vault = useVault();
  const navigate = useNavigate();
  const { pathname, state } = useLocation();
  const id = useId();
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // When the wait ends (ms), and the seconds left, ticking.
  const [until, setUntil] = useState<number | null>(null);
  const [secs, setSecs] = useState(0);

  useEffect(() => {
    if (until === null) return;
    const tick = () => {
      const s = Math.max(0, Math.ceil((until - Date.now()) / 1000));
      setSecs(s);
      if (s === 0) setUntil(null);
    };
    tick();
    const timer = window.setInterval(tick, 500);
    return () => window.clearInterval(timer);
  }, [until]);

  const waiting = until !== null && secs > 0;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (waiting || busy) return;
    if (!password) {
      setError(t("vaultunlock.enter_the_password"));
      return;
    }
    const typed = password;
    setPassword("");
    setBusy(true);
    setError(null);
    try {
      await vault.unlock(typed);
      // From a link to sign (/unlock), go back where the person came from.
      if (pathname === "/unlock") {
        const from = (state as { from?: string } | null)?.from;
        void navigate(from ?? "/", { replace: true });
      }
    } catch (err) {
      if (err instanceof VaultError && err.code === VaultCode.TOO_MANY_ATTEMPTS) {
        const wait = err.waitSecs ?? 1;
        setSecs(wait);
        setUntil(Date.now() + wait * 1000);
        setError(null);
      } else {
        setError(vaultErrorText(err));
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stack unlock">
      <div className="page-head">
        <h1>{t("vaultunlock.unlock_your_wallet")}</h1>
      </div>
      <div className="flow">
        <form className="panel flow-plate" onSubmit={(e) => void submit(e)} noValidate>
          <div className="form">
            <Field id={`${id}-pw`} label={t("vaultunlock.wallet_password")} error={error}>
              {(p) => (
                <input
                  {...p}
                  {...passwordInput("current-password")}
                  type="password"
                  autoFocus
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
              )}
            </Field>
            {waiting && (
              <p className="hint" role="status" aria-live="polite">
                {t("vaultunlock.too_many_wrong_passwords_try_again_in", { n: secs })}
              </p>
            )}
            <div className="actions">
              <button type="submit" className="key-tag" disabled={busy || waiting} aria-busy={busy || undefined}>
                {busy ? t("vaultunlock.unlocking") : t("vaultunlock.unlock")}
              </button>
            </div>
          </div>
          {vault.state === "closed" && (
            <p className="forgot">
              {t("vaultunlock.forgot_the_password")} <Link to="/restore?replace=1">{t("vaultunlock.restore_with_your_recovery_words")}</Link>
            </p>
          )}
        </form>
        <aside className="flow-aside">
          <p className="hint">{t("vaultunlock.this_browser_holds_your_wallet_sealed")}</p>
        </aside>
      </div>
    </div>
  );
}
