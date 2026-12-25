import { Card, Field, Icon, Hash, Ledger, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import { useLocation } from "react-router";
import { AnimatedQr } from "../animated-qr";
import { type Decoded, wallet } from "../api";
import { FrameCollector, framesIn } from "../frames";
import { usePageTitle } from "../layout";
import { cameraAvailable, QrScanner } from "../scan";
import { useLoaded } from "../wallet";
import { errorText, type PaymentLine, PaymentLedger, Section } from "./common";
import { t } from "../i18n/t";
import { SavingsNotices } from "../savingsNotice";

/** Show a payment (PSLT) as an animated QR code for another device to read. */
function ShowPayment({ initial }: { initial: string }) {
  const id = useId();
  const [text, setText] = useState(initial);
  const [frames, setFrames] = useState<string[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const show = async (pslt: string) => {
    setError(null);
    setFrames(null);
    try {
      setFrames((await wallet.psltFrames(pslt.trim())).frames);
    } catch (e) {
      setError(errorText(e));
    }
  };
  // A payment handed over from Send is shown straight away.
  const first = useRef(initial);
  useEffect(() => {
    if (first.current) void show(first.current);
  }, []);
  const submit = (e: FormEvent) => {
    e.preventDefault();
    void show(text);
  };
  return (
    <div className="stack">
      <form className="form" onSubmit={submit} noValidate>
        <Field id={`${id}-pslt`} label={t("transfer.payment_to_show_pslt_base64")} error={error}>
          {(p) => (
            <textarea
              {...p}
              rows={3}
              autoComplete="off"
              spellCheck={false}
              value={text}
              onChange={(e) => setText(e.target.value)}
            />
          )}
        </Field>
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={!text.trim()}>
            {t("transfer.show_as_a_qr_code")}
          </button>
        </div>
      </form>
      {frames && (
        <>
          <AnimatedQr frames={frames} label={t("transfer.the_payment_as_an_animated_qr")} />
          <p className="hint">
            {t("transfer.point_the_other_device_s_camera")}
          </p>
          <details>
            <summary>
            <Icon name="disclosure" size={18} />
            {t("transfer.the_frames_as_text")}
          </summary>
            <pre className="command">
              <code>{frames.join("\n")}</code>
            </pre>
          </details>
        </>
      )}
    </div>
  );
}

/** Read a payment from another device: the camera, or pasted frames or base64. */
function ReadPayment() {
  const id = useId();
  const info = useLoaded();
  const client = useQueryClient();
  const announce = useAnnounce();
  const collector = useRef(new FrameCollector());
  const [progress, setProgress] = useState<{ read: number; total: number | null }>({ read: 0, total: null });
  const [scanning, setScanning] = useState(false);
  const [pasted, setPasted] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<{ pslt: string; decoded: Decoded } | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string | null>(null);

  const finish = async (pslt: string) => {
    const decoded = await wallet.decode(pslt);
    setResult({ pslt, decoded });
    setScanning(false);
    announce(t("transfer.payment_read"));
  };

  const restart = () => {
    collector.current = new FrameCollector();
    setProgress({ read: 0, total: null });
    setResult(null);
    setDone(null);
    setError(null);
  };

  // One frame from the camera: kept, counted, and once every frame is in, joined by the wallet.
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
        .then((r) => finish(r.pslt))
        .catch((e: unknown) => {
          // Start over, and say why: restart() clears the error, so it is set after.
          restart();
          setError(errorText(e));
        });
    }
  };

  const submitPaste = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    setResult(null);
    try {
      const frames = framesIn(pasted);
      const pslt = frames ? (await wallet.psltFromFrames(frames)).pslt : pasted.trim();
      await finish(pslt);
      setPasted("");
    } catch (err) {
      setError(errorText(err));
    }
  };

  const act = async (what: "sign" | "broadcast") => {
    if (!result) return;
    setBusy(true);
    setError(null);
    try {
      if (what === "sign") {
        const signed = await wallet.sign(result.pslt);
        await finish(signed.pslt);
        setDone(t("transfer.signed_signed_v1", { count: signed.signed }));
      } else {
        const r = await wallet.broadcast(result.pslt);
        setDone(t("transfer.sent_transaction_txid", { txid: r.txid }));
        void client.invalidateQueries();
      }
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  // A PSLT from another device is untrusted: its outputs are shown as this wallet judges them by
  // its own keys (`mine`), never by the roles its maker wrote, and every one of them is listed.
  const outputs = result?.decoded.outputs ?? [];
  const away = outputs.filter((o) => o.mine === null);
  const toSelf = outputs.filter((o) => o.mine === "receive");
  const change = outputs.filter((o) => o.mine === "change");
  const unchecked = outputs.filter((o) => o.mine === undefined);
  const numbered = (label: string, list: Decoded["outputs"]): PaymentLine[] =>
    list.map((o, i) => ({
      key: `${label}-${i}`,
      label: list.length > 1 ? `${label} (${i + 1})` : label,
      units: o.amount_units,
      address: o.address,
      noAddress: t("transfer.an_unknown_lock"),
    }));
  const warnings = result?.decoded.warnings ?? [];
  // Signing or sending is offered only for a payment this wallet would sign as it is.
  const blocked = busy || !result?.decoded.network_matches || warnings.length > 0;
  return (
    <div className="stack">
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
        {progress.total !== null && !result ? t("transfer.read_read_of_total_frames", { read: progress.read, count: progress.total }) : ""}
      </p>
      <form className="form" onSubmit={(e) => void submitPaste(e)} noValidate>
        <Field
          id={`${id}-paste`}
          label={t("transfer.or_paste_the_frames_or_the")}
          hint={t("transfer.the_frames_ltrp_one_per_line")}
          error={error}
        >
          {(p) => (
            <textarea
              {...p}
              rows={4}
              autoComplete="off"
              spellCheck={false}
              value={pasted}
              onChange={(e) => setPasted(e.target.value)}
            />
          )}
        </Field>
        <div className="actions">
          <button type="submit" className="button-secondary" disabled={!pasted.trim()}>
            {t("transfer.read_the_payment")}
          </button>
        </div>
      </form>
      {result && (
        <Card title={t("transfer.the_payment_read")}>
          {!result.decoded.network_matches && (
            <p className="notice notice-warn" role="alert">
              {t("transfer.this_payment_is_for_another_network")}
            </p>
          )}
          {warnings.length > 0 && (
            <div className="notice notice-warn" role="alert">
              <p>{t("transfer.do_not_sign_or_send_this")}</p>
              <ul>
                {warnings.map((w) => (
                  <li key={w}>{w}</li>
                ))}
              </ul>
            </div>
          )}
          <SavingsNotices decoded={result.decoded} />
          <PaymentLedger
            lines={numbered(t("transfer.pays"), away)}
            rest={[
              ...numbered(t("transfer.to_this_wallet"), toSelf),
              ...numbered(t("transfer.change_to_this_wallet"), change),
              ...numbered(t("transfer.not_checked_by_this_wallet"), unchecked),
            ]}
            fee={{ label: t("transfer.network_fee"), units: result.decoded.fee_units }}
            figure={{ tone: "plate", sumLabel: t("transfer.pays") }}
          />
          <Ledger
            rows={[
              { label: t("transfer.signed"), value: result.decoded.complete ? t("transfer.every_input") : t("transfer.not_yet_completely") },
              { label: t("transfer.transaction"), value: <Hash value={result.decoded.txid} /> },
            ]}
          />
          {done && <p role="status">{done}</p>}
          <div className="actions">
            {!result.decoded.complete && info?.kind === "hd" && (
              <button type="button" className="key-tag" onClick={() => void act("sign")} disabled={blocked}>
                {t("transfer.sign_with_this_wallet")}
              </button>
            )}
            {result.decoded.complete && (
              <button type="button" className="key-tag" onClick={() => void act("broadcast")} disabled={blocked}>
                {t("transfer.send_it_to_the_network")}
              </button>
            )}
          </div>
          {!result.decoded.complete && info?.kind === "hd" && info.locked && (
            <p className="hint">{t("transfer.unlock_the_wallet_first_to_sign")}</p>
          )}
          <details>
            <summary>
            <Icon name="disclosure" size={18} />
            {t("transfer.show_it_as_a_qr_code")}
          </summary>
            <ShowPayment key={result.pslt} initial={result.pslt} />
          </details>
        </Card>
      )}
    </div>
  );
}

/** Move a payment between this wallet and an offline signer, as an animated QR code (SPEC [WAL-10]). */
export function TransferPage() {
  usePageTitle(t("transfer.move_a_payment"));
  const { state } = useLocation();
  const handed = typeof state === "object" && state !== null && "pslt" in state && typeof state.pslt === "string" ? state.pslt : "";
  return (
    <>
      <div className="page-head">
        <h1>{t("transfer.move_a_payment")}</h1>
      </div>
      <div className="stack plates">
        <p className="lede measure">{t("transfer.an_unsigned_or_signed_payment_a")}</p>
        <Section title={t("transfer.show_a_payment")}>
          <ShowPayment initial={handed} />
        </Section>
        <Section title={t("transfer.read_a_payment")}>
          <ReadPayment />
        </Section>
      </div>
    </>
  );
}
