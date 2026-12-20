// Open a wallet file (.ltw): the file's password, a new password for this browser, then the scan, as in a
// restore. A wallet file can be guessed at offline, which the page says.

import { Field, passwordInput, secretInput } from "@ltr/ui-kit";
import { type FormEvent, useId, useState } from "react";
import { useNavigate } from "react-router";
import { t } from "../../i18n/t";
import { checkNewPassword } from "../../pages/common";
import { useBrowserTitle, useFocusHeading, useOnboarding, vaultErrorText } from "../BrowserLayout";
import { type Restored, type ScanProgress, useVault } from "../vault";
import { ServiceLine } from "./CreatePassword";
import { ScanStatus } from "./VaultRestore";
import { markJustRestored } from "./Dashboard";

export function OpenFile() {
  useBrowserTitle(t("openfile.open_a_wallet_file"));
  const vault = useVault();
  const navigate = useNavigate();
  const { hold, release } = useOnboarding();
  const heading = useFocusHeading();
  const id = useId();
  const [file, setFile] = useState<File | null>(null);
  const [filePw, setFilePw] = useState("");
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [scanning, setScanning] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [restored, setRestored] = useState<Restored | null>(null);

  const errors = checkNewPassword(pw, again);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    if (!file || !filePw || errors.password || errors.confirm) return;
    const secret = { filePw, pw };
    setFilePw("");
    setPw("");
    setAgain("");
    setTried(false);
    setError(null);
    setScanning(true);
    setProgress(null);
    hold();
    void vault.requestPersist().catch(() => null);
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      setRestored(await vault.importFile(bytes, secret.filePw, secret.pw, { replace: false, onProgress: setProgress }));
    } catch (err) {
      release();
      setError(vaultErrorText(err));
    } finally {
      setScanning(false);
    }
  };

  const finish = () => {
    release();
    markJustRestored();
    void navigate("/", { replace: true, state: { restored: true } });
  };

  return (
    <div className="stack restore">
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("openfile.open_a_wallet_file")}
        </h1>
      </div>
      <div className="flow">
        <div className="panel flow-plate stack-s">
          {restored ? (
            <>
              <ScanStatus progress={null} restored={restored} />
              <div className="actions">
                <button type="button" className="key-tag" onClick={finish}>
                  {t("openfile.continue")}
                </button>
              </div>
            </>
          ) : scanning ? (
            <>
              <p>{t("openfile.looking_for_your_payments_this_can_take")}</p>
              <ScanStatus progress={progress} restored={null} />
            </>
          ) : (
            <form className="form" onSubmit={(e) => void submit(e)} noValidate>
              <Field
                id={`${id}-file`}
                label={t("openfile.wallet_file")}
                hint={t("openfile.a_file_saved_as_lataris_wallet_ltw")}
                error={tried && !file ? t("openfile.choose_a_wallet_file") : null}
              >
                {(p) => (
                  <input {...p} type="file" accept=".ltw" onChange={(e) => setFile(e.target.files?.[0] ?? null)} />
                )}
              </Field>
              <Field
                id={`${id}-filepw`}
                label={t("openfile.the_files_password")}
                error={tried && !filePw ? t("openfile.enter_the_files_password") : null}
              >
                {(p) => <input {...p} {...secretInput} type="password" value={filePw} onChange={(e) => setFilePw(e.target.value)} />}
              </Field>
              <Field
                id={`${id}-pw`}
                label={t("openfile.new_password_for_this_browser")}
                hint={t("openfile.at_least_10_characters_it_unlocks_the")}
                error={tried ? errors.password : null}
              >
                {(p) => <input {...p} {...passwordInput("new-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />}
              </Field>
              <Field id={`${id}-again`} label={t("openfile.type_it_again")} error={tried ? errors.confirm : null}>
                {(p) => (
                  <input {...p} {...passwordInput("new-password")} type="password" value={again} onChange={(e) => setAgain(e.target.value)} />
                )}
              </Field>
              {error && (
                <p className="field-error" role="alert">
                  {error}
                </p>
              )}
              <div className="actions">
                <button type="submit" className="key-tag">
                  {t("openfile.open_the_wallet")}
                </button>
              </div>
            </form>
          )}
        </div>
        <aside className="flow-aside">
          <p className="hint">{t("openfile.a_wallet_file_can_be_guessed_at")}</p>
          <ServiceLine />
        </aside>
      </div>
    </div>
  );
}
