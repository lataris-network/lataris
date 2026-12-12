import { Panel } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useLocation, useNavigate } from "react-router";
import { wallet } from "../api";
import { usePageTitle } from "../layout";
import { useLoaded } from "../wallet";
import { BIOMETRIC_QUERY, BiometricUnlockButton } from "./Biometric";
import { errorText, UNLOCK_CHOICES, UnlockFields } from "./common";
import { t } from "../i18n/t";

export function UnlockPage() {
  usePageTitle(t("unlock.unlock"));
  const info = useLoaded();
  const client = useQueryClient();
  const navigate = useNavigate();
  const from = (useLocation().state as { from?: string } | null)?.from ?? "/";
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const unlock = async (password: string, secs: number) => {
    setBusy(true);
    setError(null);
    try {
      await wallet.unlock(password, secs);
      await client.invalidateQueries({ queryKey: ["info"] });
      // A password unlock starts biometric unlock's failed attempts and its three days again.
      void client.invalidateQueries({ queryKey: BIOMETRIC_QUERY });
      void navigate(from);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const unlocked = info !== undefined && !info.locked;
  const unlockedByFinger = async () => {
    await client.invalidateQueries({ queryKey: ["info"] });
    void navigate(from);
  };
  return (
    <div className="stack unlock">
      <div className="page-head">
        <h1>{t("unlock.unlock_the_wallet")}</h1>
      </div>
      <div className="flow">
        <Panel className="flow-plate">
          {unlocked ? (
            <p role="status">{t("unlock.the_wallet_is_unlocked")}</p>
          ) : (
            <>
              <BiometricUnlockButton secs={UNLOCK_CHOICES[0][0]} onUnlocked={() => void unlockedByFinger()} />
              <UnlockFields busy={busy} error={error} submitText={t("unlock.unlock")} onSubmit={(p, s) => void unlock(p, s)} />
            </>
          )}
        </Panel>
        {!unlocked && <p className="flow-aside hint">{t("unlock.unlocking_lets_the_wallet_sign_payments")}</p>}
      </div>
    </div>
  );
}
