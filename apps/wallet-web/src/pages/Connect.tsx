import { Field, Panel, secretInput } from "@ltr/ui-kit";
import { type FormEvent, useState } from "react";
import { usePageTitle } from "../layout";
import { useSession } from "../session";
import { errorText } from "./common";
import { t } from "../i18n/t";

export function ConnectPage({ message }: { message?: string }) {
  usePageTitle(t("connect.sign_in"));
  const { signIn } = useSession();
  const [link, setLink] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await signIn(link);
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  // The door to the box: one plate, the way in (the link) first, then pasting it here.
  return (
    <div className="stack connect">
      <div className="page-head">
        <h1>{t("connect.sign_in_to_your_wallet")}</h1>
      </div>
      <div className="flow">
        <Panel className="flow-plate stack-s">
          {message && (
            <p className="notice" role="status">
              {message}
            </p>
          )}
          <p>{t("connect.run_this_on_the_computer_that")}</p>
          <pre className="command">
            <code>{t("connect.ltr_wallet_cli_weburl")}</code>
          </pre>
          <p className="hint">{t("connect.add_the_network_folder_and_port")}</p>
          <form className="form connect-form" onSubmit={submit} noValidate>
            <Field id="link" label={t("connect.or_paste_the_link_here")} error={error}>
              {(p) => (
                <input
                  {...p}
                  {...secretInput}
                  type="password"
                  value={link}
                  onChange={(e) => setLink(e.target.value)}
                  placeholder={t("connect.http_127_0_0_1_token")}
                />
              )}
            </Field>
            <div className="actions">
              <button type="submit" className="key-tag" disabled={busy || !link.trim()} aria-busy={busy || undefined}>
                {t("connect.sign_in")}
              </button>
            </div>
          </form>
          {busy && <p role="status">{t("connect.signing_in")}</p>}
        </Panel>
        <p className="flow-aside hint">{t("connect.the_link_signs_in_once_within")}</p>
      </div>
    </div>
  );
}
