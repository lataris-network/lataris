// "Save your key file again": a device whose own cosigner keys wait for their shared wallet gives its key file again, as
// it was made, with the password the keys were made with. Only public keys leave the service. While the words of these
// keys were never checked, the page goes to them first (SharedCreate.tsx).
import { Field, Panel, passwordInput } from "@ltr/ui-kit";
import { type FormEvent, useState } from "react";
import { Link, Navigate } from "react-router";
import { wallet } from "../api";
import { usePageTitle } from "../layout";
import { bundleFile, FRAME_BYTES, keyFileName, keysPending, pendingCount, pendingUnchecked, qrKeys } from "../shared";
import { useWalletInfo } from "../wallet";
import { errorText } from "./common";
import { KeyFileActions, KeyId, MakingKeysNote } from "./SharedParts";
import { t } from "../i18n/t";

export function KeyFilePage() {
  usePageTitle(t("shared.save_your_key_file_again"));
  const info = useWalletInfo().data;
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [file, setFile] = useState<{ keyId: string; text: string; frames?: string[] } | null>(null);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!password || busy) return;
    setBusy(true);
    setError(null);
    try {
      const { frames, key_id: keyId, ...rest } = await wallet.exportMultisigKeys({
        password,
        ...(qrKeys(pendingCount(info) ?? 0) ? { frameBytes: FRAME_BYTES } : {}),
      });
      setFile({ keyId, text: bundleFile({ ...rest, key_id: keyId }, keyId), ...(frames ? { frames } : {}) });
      setPassword("");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  // Once the service has answered: a page reloaded here waits for it.
  if (info && !keysPending(info)) return <Navigate to="/" replace />;
  if (pendingUnchecked(info)) return <Navigate to="/shared/create" replace />;
  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("shared.save_your_key_file_again")}</h1>
        <p className="lede measure">{t("shared.key_file_again_lede")}</p>
      </div>
      <div className="flow">
        <Panel className="flow-plate stack-s">
          {file ? (
            <>
              <p className="hint">
                {t("shared.key_id")} <KeyId id={file.keyId} />
              </p>
              <KeyFileActions name={keyFileName(file.keyId)} text={file.text} {...(file.frames ? { frames: file.frames } : {})} />
              <p className="hint">{t("shared.the_key_file_holds_only_public_keys")}</p>
            </>
          ) : (
            <form className="form" onSubmit={(e) => void submit(e)} noValidate>
              <Field id="shared-keyfile-pw" label={t("settings.wallet_password")} error={error}>
                {(p) => <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />}
              </Field>
              {busy && <MakingKeysNote />}
              <div className="actions">
                <button type="submit" className="key-tag" disabled={busy || !password} aria-busy={busy || undefined}>
                  {busy ? t("shared.making_your_keys") : t("shared.save_your_key_file_again")}
                </button>
              </div>
            </form>
          )}
        </Panel>
      </div>
      <p>
        <Link to="/">{t("signer.back_to_the_start")}</Link>
      </p>
    </div>
  );
}
