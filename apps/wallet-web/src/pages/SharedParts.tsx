// The pieces the shared wallet's screens have in common: a fingerprint to read aloud, a key file to save or show, a
// place to take a cosigner's key file (file, paste or QR frames), the setup's list of cosigner keys and its comparison,
// the setup file to save, and a way to start over with new keys.
import { CopyButton, Field, Hash, Icon, inDesktopApp, Ledger, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type ChangeEvent, Fragment, useId, useRef, useState } from "react";
import { AnimatedQr } from "../animated-qr";
import { type SharedSetup, wallet, type WalletInfo } from "../api";
import { FrameCollector, framesIn, WATCH_FRAME_PREFIX } from "../frames";
import { t } from "../i18n/t";
import { cameraAvailable, QrScanner } from "../scan";
import { useSession } from "../session";
import { checkCommand, type FilePlace, groupFingerprint, MAX_KEY_FILE_BYTES, readBundle, saveSetupFile, saveTextFile } from "../shared";
import { errorText } from "./common";

/** A cosigner's keys as the page holds them before the service reads them: a key file, or the frames of one. */
export interface CosignerEntry {
  /** What the person picked (a file's name, "pasted", "QR code"). */
  label: string;
  /** The addresses the file prepares, or null for frames (the service counts them). */
  addresses: number | null;
  /** The next keys of a shared wallet: the place in it the file says they are for. */
  place: FilePlace | null;
  /** What `createmultisig` takes for this cosigner: the file's JSON, or its frames. */
  value: unknown;
}

/**
 * The fingerprint of a setup, all its 40 digits: large, in ten groups of four of one width, five to a line, so that it
 * can be read aloud over a call line by line. The groups stay apart as text too (copied, or read by a screen reader).
 */
export function Fingerprint({ id, label }: { id: string; label: string }) {
  return (
    <p className="fingerprint" role="group" aria-label={label}>
      <span className="label">{label}</span>
      <code className="fingerprint-value" dir="ltr">
        {groupFingerprint(id)
          .split(" ")
          .map((g, i) => (
            <Fragment key={i}>
              {i > 0 && " "}
              <span>{g}</span>
            </Fragment>
          ))}
      </code>
    </p>
  );
}

/** A cosigner's key ID: 40 digits in groups of four, which wrap between groups on a narrow screen. */
export function KeyId({ id }: { id: string }) {
  return (
    <code className="key-id" dir="ltr">
      {groupFingerprint(id)}
    </code>
  );
}

/** This device's key file: save it, copy it, and (for a small batch) show it as an animated QR code. */
export function KeyFileActions({ name, text, frames }: { name: string; text: string; frames?: string[] }) {
  const [shown, setShown] = useState(false);
  return (
    <div className="stack-s">
      <div className="actions">
        <button type="button" className="key-tag" onClick={() => void saveTextFile(name, text)}>
          {t("shared.save_your_key_file")}
        </button>
        <span className="inline-copy">
          <CopyButton text={text} label={t("shared.copy_the_key_file")} /> <span className="hint">{t("shared.copy_the_key_file")}</span>
        </span>
        {frames && frames.length > 0 && (
          <button type="button" className="button-secondary" aria-pressed={shown} onClick={() => setShown(!shown)}>
            {shown ? t("shared.hide_the_qr_code") : t("shared.show_as_a_qr_code")}
          </button>
        )}
      </div>
      {shown && frames && (
        <>
          <AnimatedQr frames={frames} label={t("shared.key_file_as_qr")} />
          <p className="hint">{t("shared.point_the_other_camera_at_keys")}</p>
        </>
      )}
    </div>
  );
}

/**
 * Take one cosigner's key file: a file to pick, the text pasted (a file's text, or `LTRW/` frames one per line), or
 * the camera reading the frames. What is taken is checked only for being a key file; the service checks every key
 * when the setup is made. `onEntry` answers with a sentence where the file has no place here.
 */
export function BundleInput({ onEntry, disabled = false }: { onEntry: (e: CosignerEntry) => string | null; disabled?: boolean }) {
  const id = useId();
  const collector = useRef(new FrameCollector(WATCH_FRAME_PREFIX));
  const [progress, setProgress] = useState<{ read: number; total: number | null }>({ read: 0, total: null });
  const [scanning, setScanning] = useState(false);
  const [pasted, setPasted] = useState("");
  const [error, setError] = useState<string | null>(null);

  const take = (e: CosignerEntry): boolean => {
    const refused = onEntry(e);
    setError(refused);
    return refused === null;
  };
  const give = (text: string, label: string): boolean => {
    const frames = framesIn(text, WATCH_FRAME_PREFIX);
    if (frames) return take({ label, addresses: null, place: null, value: frames });
    const b = readBundle(text);
    if (!b.ok) {
      setError(b.error);
      return false;
    }
    return take({ label, addresses: b.addresses, place: b.place, value: b.file });
  };
  const onFile = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    setError(null);
    if (!file) return;
    if (file.size > MAX_KEY_FILE_BYTES) {
      setError(t("shared.file_too_large"));
      return;
    }
    give(await file.text(), file.name);
  };
  const restart = () => {
    collector.current = new FrameCollector(WATCH_FRAME_PREFIX);
    setProgress({ read: 0, total: null });
  };
  const onFrame = (text: string) => {
    const c = collector.current;
    try {
      if (c.add(text) === "duplicate") return;
    } catch (err) {
      setError(errorText(err));
      return;
    }
    setError(null);
    setProgress({ read: c.read, total: c.total });
    if (c.complete()) {
      take({ label: t("shared.qr_code"), addresses: null, place: null, value: c.frames() });
      setScanning(false);
      restart();
    }
  };
  return (
    <div className="stack-s">
      <Field id={`${id}-file`} label={t("shared.pick_a_key_file")} error={error}>
        {(p) => <input {...p} type="file" accept=".json,application/json,text/plain" disabled={disabled} onChange={(e) => void onFile(e)} />}
      </Field>
      <details>
        <summary>
          <Icon name="disclosure" size={18} />
          {t("shared.or_paste_or_scan")}
        </summary>
        <div className="stack-s">
          {cameraAvailable() && (
            <div className="actions">
              <button
                type="button"
                className="button-secondary"
                onClick={() => {
                  if (!scanning) restart();
                  setScanning(!scanning);
                }}
              >
                {scanning ? t("transfer.stop_the_camera") : t("transfer.read_with_the_camera")}
              </button>
            </div>
          )}
          {scanning && <QrScanner onText={onFrame} label={t("shared.camera_view_for_keys")} />}
          <p aria-live="polite" role="status">
            {progress.total !== null ? t("transfer.read_read_of_total_frames", { read: progress.read, count: progress.total }) : ""}
          </p>
          <Field id={`${id}-paste`} label={t("shared.paste_a_key_file")} hint={t("shared.paste_hint")}>
            {(p) => (
              <textarea {...p} rows={4} autoComplete="off" spellCheck={false} disabled={disabled} value={pasted} onChange={(e) => setPasted(e.target.value)} />
            )}
          </Field>
          <div className="actions">
            <button
              type="button"
              className="button-secondary"
              disabled={disabled || !pasted.trim()}
              onClick={() => {
                setError(null);
                if (give(pasted.trim(), t("shared.pasted"))) setPasted("");
              }}
            >
              {t("shared.use_the_pasted_text")}
            </button>
          </div>
        </div>
      </details>
    </div>
  );
}

/** Above a cosigner's 24 words, whenever they are shown: whose share they are, and that they need the setup file. */
export function ShareOfWords() {
  return (
    <p>
      {t("shared.these_24_words_are_your_share")
        .split("**")
        .map((part, i) => (i % 2 === 1 ? <strong key={i}>{part}</strong> : part))}
    </p>
  );
}

/** While this device's keys are being made: how long it can take, and that the page must stay open. */
export function MakingKeysNote() {
  return (
    <p className="notice" role="status">
      {t("shared.making_your_keys_wait")}
    </p>
  );
}

/** The setup as the service computed it: how many must sign, and every cosigner's keys, with this device marked. */
export function SetupLedger({ setup }: { setup: SharedSetup }) {
  return (
    <div className="stack-s">
      <Ledger
        rows={[
          { label: t("shared.signatures_needed"), value: t("shared.m_of_n", { m: setup.threshold, n: setup.cosigners }) },
          ...(setup.first_address ? [{ label: t("shared.first_address"), value: <Hash value={setup.first_address} full group={4} /> }] : []),
        ]}
      />
      <ol className="cosigner-keys" aria-label={t("shared.cosigner_keys")}>
        {setup.cosigner_keys.map((c) => (
          <li key={c.slot}>
            <strong>{t("shared.cosigner_n", { n: c.slot + 1 })}</strong>
            {c.own && <> · {t("shared.this_device")}</>} · {t("shared.key_id")} <KeyId id={c.key_id} />
          </li>
        ))}
      </ol>
    </div>
  );
}

/** A key file already taken: what was picked, the addresses it prepares, and a way to take another in its place. */
export function TakenFile({ entry, onRemove }: { entry: CosignerEntry; onRemove: () => void }) {
  return (
    <div className="stack-s">
      <p>
        {entry.label}
        {entry.addresses !== null && <> · {t("shared.n_keys", { count: entry.addresses })}</>}
      </p>
      <div className="actions">
        <button type="button" className="button-quiet" onClick={onRemove}>
          {t("shared.use_another_file")}
        </button>
      </div>
    </div>
  );
}

/**
 * The fingerprint, the first address and every cosigner's keys as the service computed them, compared on every device;
 * the last button works only after the tick. The same step makes a wallet, restores one and adds keys to one.
 */
export function CompareStep({
  setup,
  busy,
  error,
  compared,
  fingerprintLabel = t("shared.fingerprint"),
  note,
  ask,
  tick = t("shared.the_fingerprint_is_the_same"),
  action,
  onCompared,
  onBack,
  onRetry,
  onAction,
}: {
  setup: SharedSetup | null;
  busy: boolean;
  error: string | null;
  compared: boolean;
  fingerprintLabel?: string;
  /** A sentence on the cosigners listed. */
  note?: string;
  /** What to compare it with, where that is not every other cosigner's device. */
  ask?: string;
  tick?: string;
  action: string;
  onCompared: (c: boolean) => void;
  onBack: () => void;
  onRetry?: () => void;
  onAction: () => void;
}) {
  return (
    <div className="stack-s">
      {!setup && !error && <p role="status">{t("shared.reading_the_keys")}</p>}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {setup && (
        <>
          <Fingerprint id={setup.setup_id} label={fingerprintLabel} />
          <SetupLedger setup={setup} />
          {note && <p className="hint">{note}</p>}
          <div className="notice notice-warn" role="note">
            {ask ? (
              <p>{ask}</p>
            ) : (
              <p>
                <strong>{t("shared.compare_it_on_every_device")}</strong> {t("shared.compare_it_over_a_second_channel")}
              </p>
            )}
            <p>{t("shared.this_page_cannot_prove_it")}</p>
          </div>
          <label className="check">
            <input type="checkbox" checked={compared} disabled={busy} onChange={(e) => onCompared(e.target.checked)} />
            <span>{tick}</span>
          </label>
        </>
      )}
      <div className="actions">
        {setup && (
          <button type="button" className="key-tag" disabled={!compared || busy} aria-busy={busy || undefined} onClick={onAction}>
            {busy ? t("shared.creating") : action}
          </button>
        )}
        {error && !setup && onRetry && (
          <button type="button" className="button-secondary" onClick={onRetry} disabled={busy}>
            {t("shared.try_again")}
          </button>
        )}
        <button type="button" className="button-quiet" onClick={onBack} disabled={busy}>
          {t("shared.back")}
        </button>
      </div>
    </div>
  );
}

/**
 * The setup file, to save and to say so: what each cosigner keeps, the fingerprint to write down (`id`, where the page does
 * not show it already), the save, a tick that works only after a save that worked, and the service's record that this
 * setup's file is saved (`recordsetupsaved`), which ends the wallet's reminder.
 */
export function SaveSetup({ action, id, onSaved }: { action: string; id?: string; onSaved?: () => void }) {
  const client = useQueryClient();
  const announce = useAnnounce();
  const [given, setGiven] = useState(false);
  const [kept, setKept] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (f: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  // Asked for at every save: keys added in the meantime are in it.
  const save = () =>
    run(async () => {
      if (await saveSetupFile(wallet)) setGiven(true);
    });
  const record = () =>
    run(async () => {
      await wallet.recordSetupSaved();
      // A poll asked before the record must not bring the reminder back.
      await client.cancelQueries({ queryKey: ["info"] });
      client.setQueryData<WalletInfo>(["info"], (old) =>
        old?.loaded && old.multisig ? { ...old, multisig: { ...old.multisig, setup_saved: true } } : old,
      );
      void client.invalidateQueries({ queryKey: ["info"] });
      announce(t("shared.setup_file_saved"));
      setGiven(false);
      setKept(false);
      onSaved?.();
    });
  return (
    <div className="stack-s">
      <p>{t("shared.every_cosigner_keeps_the_setup_file")}</p>
      {id && <Fingerprint id={id} label={t("shared.fingerprint")} />}
      <p>{t("shared.write_the_fingerprint_down")}</p>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      <div className="actions">
        <button type="button" className={given ? "button-secondary" : "key-tag"} onClick={() => void save()} disabled={busy} aria-busy={busy || undefined}>
          {t("shared.save_the_setup_file")}
        </button>
      </div>
      <label className="check">
        <input type="checkbox" checked={kept} disabled={!given || busy} onChange={(e) => setKept(e.target.checked)} />
        <span>{t("shared.i_saved_the_setup_file")}</span>
      </label>
      <div className="actions">
        <button type="button" className={given ? "key-tag" : "button-secondary"} onClick={() => void record()} disabled={!given || !kept || busy}>
          {action}
        </button>
      </div>
    </div>
  );
}

/** The command that prints the fingerprint without this page, where one can be given (`checkCommand`). */
export function CommandCheck() {
  const { state } = useSession();
  const network = state.status === "ready" ? (state.network ?? "") : "";
  const command = checkCommand(network, typeof location === "undefined" ? "" : location.port, inDesktopApp());
  if (command === null) return null;
  return (
    <div className="stack-s hint">
      <p>
        {t("shared.check_on_the_command_line")} <code dir="ltr">{command}</code>
      </p>
      <p>{t("shared.command_data_folder")}</p>
    </div>
  );
}

/** Set the waiting keys aside and start over: what it means for the key file already given, a tick, the button. */
export function DiscardKeys() {
  const client = useQueryClient();
  const [sure, setSure] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const discard = async () => {
    setBusy(true);
    setError(null);
    try {
      await wallet.discardMultisigKeys();
      await client.invalidateQueries({ queryKey: ["info"] });
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <details>
      <summary>
        <Icon name="disclosure" size={18} />
        {t("shared.discard_these_keys")}
      </summary>
      <div className="stack-s">
        <div className="notice notice-warn">
          <p>{t("shared.discard_warning")}</p>
          <p>{t("shared.discard_kept")}</p>
        </div>
        <label className="check">
          <input type="checkbox" checked={sure} disabled={busy} onChange={(e) => setSure(e.target.checked)} />
          <span>{t("shared.no_shared_wallet_uses_these_keys")}</span>
        </label>
        {error && (
          <p className="field-error" role="alert">
            {error}
          </p>
        )}
        <div className="actions">
          <button type="button" className="button-secondary" disabled={!sure || busy} aria-busy={busy || undefined} onClick={() => void discard()}>
            {t("shared.discard_the_keys")}
          </button>
        </div>
      </div>
    </details>
  );
}
