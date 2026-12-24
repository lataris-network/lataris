// Paying from a shared wallet (docs/WALLET.md, "Shared wallets"): the cosigner who builds the payment signs it and
// passes it on (a file, or QR frames for a small one); the next one opens it, reads what it pays and who has signed,
// and only then unlocks and signs; once no signature is missing, one of them sends it. Copies signed separately are
// combined. Every cosigner's service decodes the payment against its own setup and keys, so what the review shows is
// that device's own judgement (a payment whose "change" pays elsewhere is shown as paying out and is refused).
import { Card, CopyButton, Field, Icon, Ledger, useAnnounce } from "@ltr/ui-kit";
import { isTestNetwork, networkLabel } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type ChangeEvent, type FormEvent, useId, useRef, useState } from "react";
import { Link } from "react-router";
import { AnimatedQr } from "../animated-qr";
import { type Decoded, wallet } from "../api";
import { FrameCollector, framesIn } from "../frames";
import { t } from "../i18n/t";
import { usePageTitle } from "../layout";
import { cameraAvailable, QrScanner } from "../scan";
import { useSession } from "../session";
import {
  cosignOffer,
  FRAME_BYTES,
  MAX_COMBINE_CHARS,
  MAX_QR_PSLT_CHARS,
  paymentFileName,
  saveTextFile,
  SIGN_UNLOCK_SECS,
  sharedOf,
  signatureProgress,
  signShared,
} from "../shared";
import type { Refusal } from "../signer";
import { useLoaded } from "../wallet";
import { errorText, UnlockFields } from "./common";
import { refusalText, SignerReview } from "./Signer";

/** The network's name where it is a test network (the review says so), else null. */
function useNetworkName(): string | null {
  const { state } = useSession();
  const network = state.status === "ready" ? state.network : undefined;
  return isTestNetwork(network) ? networkLabel(network) : null;
}

/** "1 of 2 signatures", and who has signed (the cosigners' places in the setup, this device marked). */
export function SignatureStatus({ decoded }: { decoded: Decoded }) {
  const info = useLoaded();
  const shared = sharedOf(info);
  const p = signatureProgress(decoded);
  if (p.need === 0) return null;
  const nameOf = (slot: number) =>
    shared?.own_slot === slot ? t("shared.cosigner_n_this_device", { n: slot + 1 }) : t("shared.cosigner_n", { n: slot + 1 });
  return (
    <div className="stack-s signature-status">
      <Ledger
        rows={[
          { label: t("shared.signatures"), value: t("shared.n_of_m_signatures", { have: p.have, need: p.need }) },
          {
            label: t("shared.signed_by"),
            value: p.signedBy.length === 0 ? t("shared.nobody_yet") : p.signedBy.map(nameOf).join(", "),
          },
          {
            label: t("shared.signatures_missing"),
            value: p.missing === null ? t("signer.unknown") : p.missing === 0 ? t("shared.none_missing") : String(p.missing),
          },
        ]}
      />
    </div>
  );
}

/**
 * A payment to hand to the next cosigner: the signatures so far (unless the review above it shows them: `status` false),
 * the payment as a file and, when small enough, as an animated QR code (SPEC [WAL-10]). `onSend`: no signature is missing,
 * and this device may send it.
 */
export function PassOn({
  pslt,
  decoded,
  onSend,
  sending = false,
  status = true,
}: {
  pslt: string;
  decoded: Decoded;
  onSend?: () => void;
  sending?: boolean;
  status?: boolean;
}) {
  const frames = useRef<string[] | null>(null);
  const [shown, setShown] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const small = pslt.length <= MAX_QR_PSLT_CHARS;
  const complete = decoded.signatures_missing === 0 && decoded.complete;
  const showQr = async () => {
    setError(null);
    try {
      frames.current ??= (await wallet.psltFrames(pslt, FRAME_BYTES)).frames;
      setShown(frames.current);
    } catch (e) {
      setError(errorText(e));
    }
  };
  return (
    <div className="stack-s">
      {status && <SignatureStatus decoded={decoded} />}
      <p className="notice final-note" role="status">
        <Icon name="lock" size={20} />
        <span>{complete ? t("shared.every_signature_is_in") : t("shared.pass_it_on")}</span>
      </p>
      <div className="actions">
        <button type="button" className={complete ? "button-secondary" : "key-tag"} onClick={() => void saveTextFile(paymentFileName(decoded.txid), pslt, "text/plain")}>
          {t("shared.save_the_payment_file")}
        </button>
        <span className="inline-copy">
          <CopyButton text={pslt} label={t("shared.copy_the_payment")} /> <span className="hint">{t("shared.copy_the_payment")}</span>
        </span>
        {small && (
          <button type="button" className="button-secondary" aria-pressed={shown !== null} onClick={() => (shown ? setShown(null) : void showQr())}>
            {shown ? t("shared.hide_the_qr_code") : t("shared.show_as_a_qr_code")}
          </button>
        )}
        {onSend && complete && (
          <button type="button" className="key-tag" onClick={onSend} disabled={sending} aria-busy={sending || undefined}>
            {sending ? t("send.sending") : t("shared.send")}
          </button>
        )}
      </div>
      {!small && <p className="hint">{t("shared.too_large_for_qr")}</p>}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {shown && (
        <>
          <AnimatedQr frames={shown} label={t("shared.payment_as_qr")} />
          <p className="hint">{t("shared.point_the_next_camera_at_payment")}</p>
        </>
      )}
    </div>
  );
}

/**
 * The end of Send's review for a shared wallet: "Sign and pass on" in place of "Send". The password unlocks for this one
 * signature (and the wallet is locked again); then the payment is shown with its signatures to pass on.
 */
export function SharedSendControls({
  pslt,
  decoded,
  mayGo,
  feeConfirmed = false,
  onSent,
}: {
  pslt: string;
  decoded: Decoded;
  /** What the review itself asks for is done (an address that looks like another was compared). */
  mayGo: boolean;
  /** A fee above the limits was confirmed on the form already. */
  feeConfirmed?: boolean;
  onSent: (txid: string) => void;
}) {
  const info = useLoaded();
  const client = useQueryClient();
  const announce = useAnnounce();
  const shared = sharedOf(info);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [passed, setPassed] = useState<{ pslt: string; decoded: Decoded } | null>(null);
  const [override, setOverride] = useState(feeConfirmed);
  const locked = info?.locked ?? true;
  const offer = cosignOffer(decoded, shared?.signs === true, shared?.own_slot ?? null);
  const may = mayGo && offer.sign && (!offer.override || override);
  const label = offer.override ? t("signer.sign_with_this_fee") : t("shared.sign_and_pass_on");

  const sign = async (password?: string) => {
    if (!may) return;
    setBusy(true);
    setError(null);
    try {
      const r = await signShared(wallet, { pslt, decoded }, password, offer.override && override);
      setPassed(r);
      announce(t("shared.signed"));
    } catch (e) {
      setError(errorText(e));
    } finally {
      void client.invalidateQueries({ queryKey: ["info"] });
      setBusy(false);
    }
  };
  const send = async () => {
    if (!passed) return;
    setBusy(true);
    setError(null);
    try {
      onSent((await wallet.broadcast(passed.pslt)).txid);
    } catch (e) {
      setError(errorText(e));
    } finally {
      void client.invalidateQueries();
      setBusy(false);
    }
  };
  if (passed) {
    return (
      <Card title={t("shared.signed_pass_it_on")}>
        {error && (
          <p className="field-error" role="alert">
            {error}
          </p>
        )}
        <PassOn pslt={passed.pslt} decoded={passed.decoded} onSend={() => void send()} sending={busy} />
      </Card>
    );
  }
  return (
    <Card title={t("shared.sign_and_pass_on")}>
      <p>{t("shared.you_sign_then_pass_it_on", { m: shared?.threshold ?? 2 })}</p>
      {shared && !shared.signs && <p className="notice notice-warn">{t("shared.this_device_holds_no_keys")}</p>}
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {offer.override && <FeeTick refusal={decoded.refusal as Refusal} override={override} onOverride={setOverride} busy={busy} />}
      {locked ? (
        <UnlockFields busy={busy} disabled={!may} error={null} duration={false} submitText={label} onSubmit={(pw) => void sign(pw)} />
      ) : (
        <div className="actions">
          <button type="button" className="key-tag" onClick={() => void sign()} disabled={busy || !may} aria-busy={busy || undefined}>
            {busy ? t("shared.signing") : label}
          </button>
        </div>
      )}
      <p className="hint">{t("send.the_wallet_unlocks_only_to_sign")}</p>
    </Card>
  );
}

/** The tick that lifts the one refusal a person may lift: a fee above this wallet's limits. */
function FeeTick({ refusal, override, onOverride, busy }: { refusal?: Refusal; override: boolean; onOverride: (o: boolean) => void; busy: boolean }) {
  return (
    <div className="stack-s">
      {refusal && (
        <div className="notice notice-warn" role="alert">
          <p>
            <strong>{t("shared.refused_unless_overridden")}</strong>
          </p>
          <p>{refusalText(refusal, true)}</p>
        </div>
      )}
      <label className="check">
        <input type="checkbox" checked={override} disabled={busy} onChange={(e) => onOverride(e.target.checked)} />
        <span>{t("signer.override_fee")}</span>
      </label>
    </div>
  );
}

/** Read a payment (PSLT) from a file, pasted text or frames. */
function ReadPslt({ onRead, label }: { onRead: (pslt: string) => Promise<void>; label?: string }) {
  const id = useId();
  const collector = useRef(new FrameCollector());
  const [progress, setProgress] = useState<{ read: number; total: number | null }>({ read: 0, total: null });
  const [scanning, setScanning] = useState(false);
  const [pasted, setPasted] = useState("");
  const [error, setError] = useState<string | null>(null);
  const restart = () => {
    collector.current = new FrameCollector();
    setProgress({ read: 0, total: null });
    setError(null);
  };
  const take = async (text: string) => {
    setError(null);
    try {
      const frames = framesIn(text);
      const pslt = frames ? (await wallet.psltFromFrames(frames)).pslt : text.trim();
      await onRead(pslt);
      setPasted("");
      setScanning(false);
    } catch (e) {
      setError(errorText(e));
    }
  };
  const onFile = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file) return;
    if (file.size > 1 << 20) {
      setError(t("shared.that_file_is_too_large"));
      return;
    }
    await take(await file.text());
  };
  const onFrame = (text: string) => {
    const c = collector.current;
    try {
      if (c.add(text) === "duplicate") return;
    } catch (e) {
      setError(errorText(e));
      return;
    }
    setError(null);
    setProgress({ read: c.read, total: c.total });
    if (c.complete()) {
      wallet
        .psltFromFrames(c.frames())
        .then((r) => onRead(r.pslt))
        .then(() => setScanning(false))
        .catch((e: unknown) => {
          restart();
          setError(errorText(e));
        });
    }
  };
  return (
    <div className="stack-s">
      <Field id={`${id}-file`} label={label ?? t("shared.open_a_payment_file")} error={error}>
        {(p) => <input {...p} type="file" accept=".pslt,.txt,text/plain" onChange={(e) => void onFile(e)} />}
      </Field>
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
      {scanning && <QrScanner onText={onFrame} label={t("transfer.camera_view_for_reading_the_animated")} />}
      <p aria-live="polite" role="status">
        {progress.total !== null ? t("transfer.read_read_of_total_frames", { read: progress.read, count: progress.total }) : ""}
      </p>
      <form
        className="form"
        onSubmit={(e: FormEvent) => {
          e.preventDefault();
          void take(pasted);
        }}
        noValidate
      >
        <Field id={`${id}-paste`} label={t("transfer.or_paste_the_frames_or_the")} hint={t("transfer.the_frames_ltrp_one_per_line")}>
          {(p) => <textarea {...p} rows={3} autoComplete="off" spellCheck={false} value={pasted} onChange={(e) => setPasted(e.target.value)} />}
        </Field>
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={!pasted.trim()}>
            {t("transfer.read_the_payment")}
          </button>
        </div>
      </form>
    </div>
  );
}

/** What the cosigner reads before signing: the payment as this wallet judges it, who has signed, and any refusal in words. */
export function CosignReview({ decoded, network }: { decoded: Decoded; network: string | null }) {
  return (
    <div className="stack">
      <SignerReview decoded={decoded} network={network} shared />
      <SignatureStatus decoded={decoded} />
    </div>
  );
}

/**
 * What the review offers: "Sign" (with the password, while locked) only for a payment this device may sign, in the words of
 * `cosignOffer`; the payment to pass on once signed; "Send" only when no signature is missing.
 */
export function CosignActions({
  pslt,
  decoded,
  signs,
  ownSlot,
  locked,
  busy,
  error,
  signed,
  onSign,
  onSend,
}: {
  pslt: string;
  decoded: Decoded;
  signs: boolean;
  ownSlot: number | null;
  locked: boolean;
  busy: boolean;
  error: string | null;
  signed: boolean;
  /** `highFee`: the person confirmed a fee above the limits. */
  onSign: (password: string | undefined, highFee: boolean) => void;
  onSend: () => void;
}) {
  const offer = cosignOffer(decoded, signs, ownSlot);
  const [override, setOverride] = useState(false);
  const may = !offer.override || override;
  const label = offer.override ? t("signer.sign_with_this_fee") : t("shared.sign");
  const refused = decoded.refusal !== null && decoded.refusal !== undefined && !(decoded.refusal as Refusal).overridable;
  return (
    <Card title={signed ? t("shared.signed_pass_it_on") : offer.sign ? t("shared.sign") : t("shared.pass_it_on_or_send")}>
      {error && (
        <p className="field-error" role="alert">
          {error}
        </p>
      )}
      {offer.sign && offer.override && <FeeTick override={override} onOverride={setOverride} busy={busy} />}
      {offer.sign &&
        (locked ? (
          <UnlockFields busy={busy} disabled={!may} error={null} duration={false} submitText={label} onSubmit={(pw) => onSign(pw, offer.override && override)} />
        ) : (
          <div className="actions">
            <button type="button" className="key-tag" onClick={() => onSign(undefined, offer.override && override)} disabled={busy || !may} aria-busy={busy || undefined}>
              {busy ? t("shared.signing") : label}
            </button>
          </div>
        ))}
      {offer.sign && <p className="hint">{t("send.the_wallet_unlocks_only_to_sign")}</p>}
      {!offer.sign && !offer.send && !decoded.complete && !refused && <p className="notice">{offer.signed ? t("shared.already_signed") : t("shared.cannot_sign_this")}</p>}
      {(signed || !offer.sign) && !refused && <PassOn pslt={pslt} decoded={decoded} {...(offer.send ? { onSend } : {})} sending={busy} status={false} />}
    </Card>
  );
}

/** "Sign a payment" of a shared wallet: open a payment, read it, sign it, pass it on or send it; combine two copies. */
export function SharedSignPage() {
  usePageTitle(t("shared.sign_a_payment"));
  const info = useLoaded();
  const shared = sharedOf(info);
  const client = useQueryClient();
  const announce = useAnnounce();
  const network = useNetworkName();
  const [read, setRead] = useState<{ pslt: string; decoded: Decoded } | null>(null);
  const [signed, setSigned] = useState(false);
  const [combining, setCombining] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sent, setSent] = useState<string | null>(null);

  const open = async (pslt: string) => {
    const decoded = await wallet.decode(pslt);
    setRead({ pslt, decoded });
    setSigned(false);
    setSent(null);
    setError(null);
    announce(t("transfer.payment_read"));
  };
  const combine = async (other: string) => {
    if (!read) return;
    if (read.pslt.length + other.length > MAX_COMBINE_CHARS) throw new Error(t("shared.copies_too_large_together"));
    const merged = await wallet.combinePslt([read.pslt, other.trim()]);
    await open(merged.pslt);
    setCombining(false);
  };
  const offer = read ? cosignOffer(read.decoded, shared?.signs === true, shared?.own_slot ?? null) : null;
  const locked = info?.locked ?? true;

  const sign = async (password: string | undefined, highFee: boolean) => {
    if (!read || !offer?.sign) return;
    setBusy(true);
    setError(null);
    try {
      // Read again with the keys at hand: it must be judged as on the screen, and what comes back is the payment reviewed.
      const r = await signShared(wallet, read, password, highFee);
      setRead(r);
      setSigned(true);
      announce(t("shared.signed"));
    } catch (e) {
      setError(errorText(e));
    } finally {
      void client.invalidateQueries({ queryKey: ["info"] });
      setBusy(false);
    }
  };
  const send = async () => {
    if (!read || !offer?.send) return;
    setBusy(true);
    setError(null);
    try {
      setSent((await wallet.broadcast(read.pslt)).txid);
      announce(t("send.payment_sent"));
    } catch (e) {
      setError(errorText(e));
    } finally {
      void client.invalidateQueries();
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("shared.sign_a_payment")}</h1>
        <p className="lede measure">{t("shared.sign_lede")}</p>
      </div>
      {!read && (
        <Card title={t("shared.open_a_payment")}>
          <ReadPslt onRead={open} />
        </Card>
      )}
      {read && offer && (
        <>
          <Card title={t("shared.check_before_you_sign")}>
            <CosignReview decoded={read.decoded} network={network} />
          </Card>
          {sent ? (
            <Card title={t("send.payment_sent")}>
              <p role="status">{t("shared.sent_it", { txid: sent })}</p>
              <p>
                <Link to={`/tx/${sent}`}>{t("send.see_your_history")}</Link>
              </p>
            </Card>
          ) : (
            <CosignActions
              pslt={read.pslt}
              decoded={read.decoded}
              signs={shared?.signs === true}
              ownSlot={shared?.own_slot ?? null}
              locked={locked}
              busy={busy}
              error={error}
              signed={signed}
              onSign={(pw, highFee) => void sign(pw, highFee)}
              onSend={() => void send()}
            />
          )}
          <Card title={t("shared.combine")}>
            <p>{t("shared.combine_lede")}</p>
            {combining ? (
              <ReadPslt onRead={combine} label={t("shared.open_the_other_copy")} />
            ) : (
              <div className="actions">
                <button type="button" className="button-secondary" onClick={() => setCombining(true)} disabled={busy}>
                  {t("shared.combine_with_another_copy")}
                </button>
              </div>
            )}
          </Card>
          <div className="actions">
            <button
              type="button"
              className="button-quiet"
              onClick={() => {
                setRead(null);
                setSigned(false);
                setSent(null);
              }}
              disabled={busy}
            >
              {t("signer.read_another_payment")}
            </button>
          </div>
        </>
      )}
    </div>
  );
}
