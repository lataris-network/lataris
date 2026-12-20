// Settings of the browser wallet: auto-lock, storage, the wallet file, the password, the recovery card,
// removing the wallet from this browser, and About.

import { Field, formatNumber, Hash, Ledger, networkLabel, passwordInput, Status, ThemeSwitch, useAnnounce } from "@ltr/ui-kit";
import { type FormEvent, useEffect, useId, useState } from "react";
import { Link } from "react-router";
import { WalletLanguageMenu } from "../../i18n/language";
import { t } from "../../i18n/t";
import { checkNewPassword, Section } from "../../pages/common";
import { useBrowserTitle, useFocusHeading, vaultErrorText } from "../BrowserLayout";
import { activateUpdate, type ReleaseInfo, releaseStatus } from "../../sw/tripwire";
import { useIosInstallNeeded } from "../install";
import { useVault } from "../vault";
import { saveWalletFile, TapAgain, toWalletFile, useWalletFile } from "./KeepData";
import { BROWSER_NETWORK } from "../network";

/** The release check, and the "Update" offer (src/sw/tripwire.ts). "Signed" is said of this build only when its
 * own worker found it in the signed list; otherwise only of the release the site serves, and never of a
 * waiting update, which nothing here can check. */
function Release() {
  const [info, setInfo] = useState<ReleaseInfo | null>(null);
  useEffect(() => {
    if (!import.meta.env.PROD) return;
    let live = true;
    releaseStatus()
      .then((r) => live && setInfo(r))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, []);
  const status = info?.status ?? null;
  return (
    <>
      <p>
        {status === "signed" && info?.running === true && t("vaultsettings.this_build_is_a_signed_release")}
        {status === "signed" &&
          info?.running !== true &&
          (info?.version === undefined
            ? t("vaultsettings.the_release_this_site_serves_is_signed")
            : t("vaultsettings.the_release_this_site_serves_is_signed_version", { version: info.version }))}
        {status === "no-keys" && t("vaultsettings.not_signed_release_keys_dont_exist_yet")}
        {status === "unsigned" && t("vaultsettings.this_build_is_not_a_signed_release")}
        {status === "unsupported" && t("vaultsettings.this_browser_cannot_verify_releases")}
        {status === null && t("vaultsettings.the_release_check_runs_once_this")}
      </p>
      <p className="hint">{t("vaultsettings.the_desktop_app_verifies_its_own")}</p>
      {info?.update && (
        <p>
          <button type="button" className="key-tag" onClick={activateUpdate}>
            {t("vaultsettings.update")}
          </button>
        </p>
      )}
    </>
  );
}

const MIN_MINUTES = 1;
const MAX_MINUTES = 60;

function AutoLock() {
  const vault = useVault();
  const announce = useAnnounce();
  const id = useId();
  const [value, setValue] = useState(String(vault.autolockMinutes));
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setSaved(false);
    const n = Number(value);
    if (!Number.isInteger(n) || n < MIN_MINUTES || n > MAX_MINUTES) {
      setError(t("vaultsettings.enter_a_whole_number_from_1_to_60"));
      return;
    }
    setError(null);
    try {
      await vault.setAutolock(n);
      setSaved(true);
      announce(t("vaultsettings.auto_lock_saved"));
    } catch (err) {
      setError(vaultErrorText(err));
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <Field
        id={`${id}-minutes`}
        label={t("vaultsettings.lock_signing_after_minutes_without_use")}
        hint={t("vaultsettings.viewing_your_balance_and_history_stays_open")}
        error={error}
      >
        {(p) => (
          <input
            {...p}
            type="number"
            inputMode="numeric"
            min={MIN_MINUTES}
            max={MAX_MINUTES}
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
        )}
      </Field>
      {saved && <p role="status">{t("vaultsettings.auto_lock_saved")}</p>}
      <div className="actions">
        <button type="submit" className="button-secondary">
          {t("vaultsettings.save")}
        </button>
      </div>
    </form>
  );
}

function Storage() {
  const vault = useVault();
  const installFirst = useIosInstallNeeded();
  const announce = useAnnounce();
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState(false);
  const ask = async () => {
    setBusy(true);
    setRefused(false);
    try {
      const kept = await vault.requestPersist();
      setRefused(!kept);
      if (kept) announce(t("vaultsettings.this_browser_keeps_the_wallet_data"));
    } catch {
      setRefused(true);
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="stack-s">
      {installFirst && <p>{t("vaultsettings.a_browser_on_an_iphone_or_ipad_can_erase")}</p>}
      {vault.persisted === true && (
        <p role="status">
          <Status kind="done">{t("vaultsettings.kept")}</Status> {t("vaultsettings.this_browser_keeps_the_wallet_data")}
        </p>
      )}
      {vault.persisted !== true && (
        <>
          <p role="status">
            <Status kind="pending" tone="warn">
              {t("vaultsettings.may_be_deleted")}
            </Status>{" "}
            {t("vaultsettings.this_browser_may_delete_this_wallets")}
          </p>
          {refused && <p className="hint">{t("vaultsettings.the_browser_said_no_the_wallet")}</p>}
          <div className="actions">
            <button type="button" className="button-secondary" disabled={busy} onClick={() => void ask()}>
              {t("vaultsettings.ask_the_browser_to_keep_it")}
            </button>
          </div>
        </>
      )}
    </div>
  );
}

function WalletFile() {
  const vault = useVault();
  const { file, refresh } = useWalletFile();
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [again, setAgain] = useState(false);
  const download = async () => {
    setError(null);
    setSaved(false);
    setAgain(false);
    try {
      const result = await saveWalletFile(file ?? toWalletFile(await vault.exportFile()));
      if (result === "saved") refresh();
      setSaved(result === "saved");
      setAgain(result === "retry");
    } catch (e) {
      setError(vaultErrorText(e));
    }
  };
  return (
    <div className="stack-s">
      <p>{t("vaultsettings.the_wallet_file_is_this_wallet_sealed")}</p>
      <p className="hint">{t("vaultsettings.a_wallet_file_can_be_guessed_at")}</p>
      {saved && (
        <p role="status">
          <Status kind="done">{t("vaultsettings.wallet_file_saved")}</Status>
        </p>
      )}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="button" className="button-secondary" onClick={() => void download()}>
          {t("vaultsettings.download")}
        </button>
      </div>
      <TapAgain show={again} />
    </div>
  );
}

function ChangePassword() {
  const vault = useVault();
  const announce = useAnnounce();
  const id = useId();
  const [old, setOld] = useState("");
  const [pw, setPw] = useState("");
  const [again, setAgain] = useState("");
  const [tried, setTried] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const errors = checkNewPassword(pw, again);
  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTried(true);
    setDone(false);
    if (!old || errors.password || errors.confirm) return;
    setError(null);
    const [from, to] = [old, pw];
    setOld("");
    setPw("");
    setAgain("");
    try {
      await vault.changePassword(from, to);
      setTried(false);
      setDone(true);
      announce(t("vaultsettings.password_changed"));
    } catch (err) {
      setError(vaultErrorText(err));
    }
  };
  return (
    <form className="form" onSubmit={(e) => void submit(e)} noValidate>
      <Field
        id={`${id}-old`}
        label={t("vaultsettings.current_password")}
        error={tried && !old ? t("vaultsettings.enter_the_current_password") : error}
      >
        {(p) => <input {...p} {...passwordInput("current-password")} type="password" value={old} onChange={(e) => setOld(e.target.value)} />}
      </Field>
      <Field
        id={`${id}-new`}
        label={t("vaultsettings.new_password")}
        hint={t("vaultsettings.at_least_10_characters_nobody_can_reset")}
        error={tried ? errors.password : null}
      >
        {(p) => <input {...p} {...passwordInput("new-password")} type="password" value={pw} onChange={(e) => setPw(e.target.value)} />}
      </Field>
      <Field id={`${id}-again`} label={t("vaultsettings.type_it_again")} error={tried ? errors.confirm : null}>
        {(p) => <input {...p} {...passwordInput("new-password")} type="password" value={again} onChange={(e) => setAgain(e.target.value)} />}
      </Field>
      {done && <p role="status">{t("vaultsettings.the_password_is_changed")}</p>}
      <div className="actions">
        <button type="submit" className="button-secondary">
          {t("vaultsettings.change_password")}
        </button>
      </div>
    </form>
  );
}

function Remove() {
  const vault = useVault();
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const remove = async () => {
    setBusy(true);
    setError(null);
    try {
      await vault.forget();
    } catch (e) {
      setError(vaultErrorText(e));
      setBusy(false);
    }
  };
  if (!confirming) {
    return (
      <div className="stack-s">
        <p>{t("vaultsettings.removing_deletes_the_wallet_from_this")}</p>
        <div className="actions">
          <button type="button" className="button-secondary" onClick={() => setConfirming(true)}>
            {t("vaultsettings.remove_from_this_browser")}
          </button>
        </div>
      </div>
    );
  }
  return (
    <div className="stack-s" role="group" aria-labelledby="remove-q">
      <p id="remove-q" className="notice notice-warn">
        <strong>{t("vaultsettings.remove_this_wallet_from_this_browser")}</strong> {t("vaultsettings.only_your_24_recovery_words_bring")}
      </p>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="button" className="button-secondary" disabled={busy} onClick={() => void remove()}>
          {t("vaultsettings.yes_remove_the_wallet")}
        </button>
        <button type="button" className="button-quiet" disabled={busy} onClick={() => setConfirming(false)}>
          {t("vaultsettings.keep_the_wallet")}
        </button>
      </div>
    </div>
  );
}

export function VaultSettings() {
  useBrowserTitle(t("vaultsettings.settings"));
  const vault = useVault();
  const heading = useFocusHeading();
  return (
    <>
      <div className="page-head">
        <h1 ref={heading} tabIndex={-1}>
          {t("vaultsettings.settings")}
        </h1>
      </div>
      <div className="stack settings">
        <Section title={t("vaultsettings.auto_lock")} id="s-autolock">
          <AutoLock />
        </Section>
        <Section title={t("vaultsettings.storage")} id="s-storage">
          <Storage />
        </Section>
        <Section title={t("vaultsettings.wallet_file")} id="s-file">
          <WalletFile />
        </Section>
        <Section title={t("vaultsettings.change_password")} id="s-password">
          <ChangePassword />
        </Section>
        <Section title={t("settings.appearance")} id="s-appearance">
          <ThemeSwitch
            legend={t("settings.colour_scheme")}
            hint={t("settings.the_default_follows_your_device")}
            names={{ system: t("settings.follow_my_device"), light: t("settings.light"), dark: t("settings.dark") }}
          />
          <WalletLanguageMenu />
        </Section>
        <Section title={t("vaultsettings.recovery_card")} id="s-card">
          <p>{t("vaultsettings.print_a_card_with_everything_a")}</p>
          <p>
            <Link className="button button-secondary" to="/recovery-card">
              {t("vaultsettings.open_the_recovery_card")}
            </Link>
          </p>
        </Section>
        <Section title={t("vaultsettings.remove_from_this_browser")} id="s-remove">
          <Remove />
        </Section>
        <Section title={t("vaultsettings.about")} id="s-about">
          <Ledger
            rows={[
              { label: t("vaultsettings.network"), value: networkLabel(BROWSER_NETWORK) },
              { label: t("vaultsettings.build"), value: vault.buildHash ? <Hash value={vault.buildHash} keep={8} /> : "—" },
              { label: t("vaultsettings.epoch"), value: vault.epoch === null ? "—" : formatNumber(vault.epoch) },
            ]}
          />
          <Release />
        </Section>
      </div>
    </>
  );
}
