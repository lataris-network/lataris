// Settings of a shared wallet: its fingerprint, how many must sign, the cosigners (which is this device), the addresses
// left, the setup file again, and "Add more keys" (docs/WALLET.md, "Shared wallets", "More addresses"): the setup has a
// finite window of addresses, and every cosigner's next batch of keys is added in its place, after the cosigners
// compare the new fingerprint as they did when the wallet was made.
import { Field, Ledger, passwordInput, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { type KeyBundle, type SharedSetup, wallet } from "../api";
import { t } from "../i18n/t";
import { bundleFile, FRAME_BYTES, keyFileName, nextKeys, placeOfFile, QR_KEYS, setupFileFits, setupFits, sharedOf, writeKeys } from "../shared";
import { useLoaded } from "../wallet";
import { errorText, Section } from "./common";
import { BundleInput, CommandCheck, CompareStep, type CosignerEntry, Fingerprint, KeyFileActions, MakingKeysNote, SaveSetup, SetupLedger, TakenFile } from "./SharedParts";

/** The shared wallet's own section of Settings (nothing for any other wallet). */
export function SharedSettings() {
  const info = useLoaded();
  const shared = sharedOf(info);
  if (!shared) return null;
  const left = Math.min(shared.keys_left.receive, shared.keys_left.change);
  return (
    <>
      <Section title={t("shared.shared_wallet")}>
        <div className="stack-s">
          <Fingerprint id={shared.setup_id} label={t("shared.fingerprint")} />
          <p className="hint">{t("shared.compare_it_with_the_other_cosigners")}</p>
          <SetupLedger setup={shared} />
          <Ledger
            rows={[
              { label: t("shared.addresses_left"), value: t("shared.receive_and_change", { receive: shared.keys_left.receive, change: shared.keys_left.change }) },
              { label: t("shared.this_device_signs"), value: shared.signs ? t("shared.yes") : t("shared.no") },
            ]}
          />
          {left < 100 && <p className="notice notice-warn">{t("shared.few_addresses_left")}</p>}
          <p className="hint">{t("shared.after_a_theft")}</p>
          <CommandCheck />
        </div>
      </Section>
      <Section title={t("shared.the_setup_file")}>
        <div className="stack-s">
          {shared.setup_saved === false && <p className="notice notice-warn">{t("shared.setup_file_not_saved")}</p>}
          <SaveSetup action={t("shared.done")} />
        </div>
      </Section>
      <Section title={t("shared.add_more_keys")}>
        <AddKeys setup={shared} />
      </Section>
      {shared.signs && info?.txcount === 0 && (
        <Section title={t("shared.remove_this_shared_wallet")}>
          <RemoveShared setupId={shared.setup_id} />
        </Section>
      )}
    </>
  );
}

/** The removal is asked for only with the password and after the tick. */
export const mayRemove = (password: string, nobodyWasGivenAnAddress: boolean) => password !== "" && nobodyWasGivenAnAddress;

/**
 * Take away a shared wallet made from a wrong setup, while no payment ever reached it: this device's keys wait again for the
 * right one, with the same words and key file. The service checks that, and the password, before it changes anything.
 */
export function RemoveShared({ setupId }: { setupId: string }) {
  const client = useQueryClient();
  const [password, setPassword] = useState("");
  const [sure, setSure] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const remove = async (e: FormEvent) => {
    e.preventDefault();
    if (!mayRemove(password, sure) || busy) return;
    setBusy(true);
    setError(null);
    try {
      await wallet.discardMultisigWallet(password, setupId);
      await client.invalidateQueries();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  return (
    <form className="form" onSubmit={(e) => void remove(e)} noValidate>
      <p>{t("shared.remove_lede")}</p>
      <p>{t("shared.remove_keeps_the_keys")}</p>
      <Field id="shared-remove-pw" label={t("settings.wallet_password")}>
        {(p) => <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />}
      </Field>
      <label className="check">
        <input type="checkbox" checked={sure} disabled={busy} onChange={(e) => setSure(e.target.checked)} />
        <span>{t("shared.no_address_was_given_out")}</span>
      </label>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="submit" className="button-secondary" disabled={!mayRemove(password, sure) || busy} aria-busy={busy || undefined}>
          {t("shared.remove_this_shared_wallet")}
        </button>
      </div>
    </form>
  );
}

type Stage = "start" | "collect" | "compare" | "done";

/** Add the next batch of every cosigner's keys: this device's own, the others' files (each goes to the place it names), the
 * new fingerprint, and the setup file again. */
export function AddKeys({ setup }: { setup: SharedSetup }) {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [stage, setStage] = useState<Stage>("start");
  const [password, setPassword] = useState("");
  const [qr, setQr] = useState(false);
  const [own, setOwn] = useState<{ keyId: string; text: string; value: KeyBundle; frames?: string[] } | null>(null);
  const [others, setOthers] = useState<Record<number, CosignerEntry>>({});
  const [next, setNext] = useState<SharedSetup | null>(null);
  const [compared, setCompared] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ownSlot = setup.own_slot ?? 0;
  // As many keys as the setup file has room for: one the page could not save or restore is never made.
  const room = nextKeys(setup);
  const slots = Array.from({ length: setup.cosigners }, (_, i) => i);

  // The wallet is unlocked for the one call (a browser unlocks only for its own use of the keys), then locked again.
  const unlocked = async <T,>(f: () => Promise<T>): Promise<T> => {
    await wallet.unlock(password, 60);
    try {
      return await f();
    } finally {
      await wallet.lock().catch(() => undefined);
      void client.invalidateQueries({ queryKey: ["info"] });
    }
  };
  const start = async (e: FormEvent) => {
    e.preventDefault();
    if (!password || busy) return;
    setBusy(true);
    setError(null);
    try {
      const r = await unlocked(() =>
        wallet.exportMultisigKeys({ count: qr ? QR_KEYS : room, start: setup.keys.receive, ...(qr ? { frameBytes: FRAME_BYTES } : {}) }),
      );
      const { frames, key_id: keyId, ...file } = r;
      const value: KeyBundle = { ...file, key_id: keyId };
      setOwn({ keyId, text: bundleFile(value, keyId), value, ...(frames ? { frames } : {}) });
      setStage("collect");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const list = (): unknown[] | null => {
    if (!own) return null;
    const out: unknown[] = [];
    for (const s of slots) {
      const v = s === ownSlot ? own.value : others[s]?.value;
      if (v === undefined) return null;
      out.push(v);
    }
    return out;
  };
  const compare = async () => {
    const cosigners = list();
    if (!cosigners) return;
    if (!setupFits(cosigners)) {
      setError(t("shared.files_too_large_together", { n: setup.cosigners, count: room }));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const extended = await unlocked(() => wallet.importMultisigKeys(cosigners, true));
      if (!setupFileFits(extended)) throw new Error(t("shared.setup_file_would_be_too_large", { count: room }));
      setNext(extended);
      setCompared(false);
      setStage("compare");
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  const add = async () => {
    const cosigners = list();
    if (!cosigners || !next || !compared) return;
    setBusy(true);
    setError(null);
    try {
      // The wallet writes what it computed: it must be the setup the cosigners compared.
      await unlocked(() => writeKeys(wallet, { cosigners, preview: next, compared }));
      setPassword("");
      setOthers({});
      setStage("done");
      announce(t("shared.keys_added"));
      void client.invalidateQueries();
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(false);
    }
  };
  // A key file names its cosigner's place and the setup it was made for; frames do not, and go where they were read.
  const take = (slot: number, e: CosignerEntry): string | null => {
    const to = placeOfFile(setup, slot, e.place);
    if ("error" in to) return to.error;
    setOthers((o) => ({ ...o, [to.slot]: e }));
    return null;
  };
  const reset = () => {
    setStage("start");
    setOwn(null);
    setOthers({});
    setNext(null);
    setCompared(false);
    setError(null);
  };
  const errorLine = error && (
    <p className="field-error" role="alert">
      {error}
    </p>
  );
  if (stage === "start" && room === 0) return <p className="notice">{t("shared.no_room_for_more_keys")}</p>;
  if (stage === "start") {
    return (
      <form className="form" onSubmit={(e) => void start(e)} noValidate>
        <p>{t("shared.add_more_keys_lede")}</p>
        <Field id="shared-add-pw" label={t("settings.wallet_password")} hint={t("shared.the_wallet_unlocks_only_for_this_step")}>
          {(p) => <input {...p} {...passwordInput("current-password")} type="password" value={password} onChange={(e) => setPassword(e.target.value)} />}
        </Field>
        {room >= QR_KEYS && (
          <label className="check">
            <input type="checkbox" checked={qr} onChange={(e) => setQr(e.target.checked)} />
            <span>{t("shared.keys_file_and_qr", { count: QR_KEYS })}</span>
          </label>
        )}
        {errorLine}
        {busy && <MakingKeysNote />}
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={busy || !password} aria-busy={busy || undefined}>
            {busy ? t("shared.making_your_keys") : t("shared.make_the_next_keys")}
          </button>
        </div>
      </form>
    );
  }
  if (stage === "collect" && own) {
    const ready = slots.every((s) => s === ownSlot || others[s] !== undefined);
    return (
      <div className="stack-s">
        <p>{t("shared.give_the_new_key_file")}</p>
        <KeyFileActions name={keyFileName(own.keyId)} text={own.text} {...(own.frames ? { frames: own.frames } : {})} />
        <ol className="cosigner-slots">
          {slots.map((s) => (
            <li key={s}>
              <h3>{t("shared.cosigner_n", { n: s + 1 })}</h3>
              {s === ownSlot ? (
                <p>{t("shared.this_device")}</p>
              ) : others[s] ? (
                <TakenFile
                  entry={others[s]}
                  onRemove={() => {
                    const rest = { ...others };
                    delete rest[s];
                    setOthers(rest);
                  }}
                />
              ) : (
                <BundleInput onEntry={(e) => take(s, e)} />
              )}
            </li>
          ))}
        </ol>
        {errorLine}
        <div className="actions">
          <button type="button" className="key-tag" disabled={!ready || busy} aria-busy={busy || undefined} onClick={() => void compare()}>
            {busy ? t("shared.reading_the_keys") : t("shared.compare_the_new_setup")}
          </button>
          <button type="button" className="button-quiet" onClick={reset} disabled={busy}>
            {t("shared.cancel")}
          </button>
        </div>
      </div>
    );
  }
  if (stage === "compare" && next) {
    return (
      <CompareStep
        setup={next}
        busy={busy}
        error={error}
        compared={compared}
        fingerprintLabel={t("shared.new_fingerprint")}
        action={t("shared.add_the_keys")}
        onCompared={setCompared}
        onBack={() => setStage("collect")}
        onAction={() => void add()}
      />
    );
  }
  return (
    <div className="stack-s">
      <p role="status">{t("shared.keys_added")}</p>
      <p>{t("shared.save_the_setup_file_again_after_adding")}</p>
      <SaveSetup action={t("shared.done")} {...(next ? { id: next.setup_id } : {})} onSaved={reset} />
    </div>
  );
}
