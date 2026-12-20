// A watch-only wallet of an offline phone (docs/SIGNER.md, "A phone as offline signer"): the phone shows its public
// keys as an animated QR code (`LTRW/` frames); this page reads them by camera or paste, shows what they hold to
// compare with the phone's screen, and makes the wallet. It then receives and builds payments here, and the phone
// signs them (Move a payment).
import { Card, Field, Panel, useAnnounce } from "@ltr/ui-kit";
import { useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useId, useRef, useState } from "react";
import { Link, useNavigate } from "react-router";
import { wallet } from "../api";
import { FrameCollector, framesIn, WATCH_FRAME_PREFIX } from "../frames";
import { t } from "../i18n/t";
import { usePageTitle } from "../layout";
import { cameraAvailable, QrScanner } from "../scan";
import type { WatchSummary } from "../signer";
import { errorText } from "./common";
import { WatchSummaryLedger } from "./Signer";

/** Read an offline phone's export and make a watch-only wallet of it (route /watch-only, no wallet loaded). */
export function WatchOnlyPage() {
  usePageTitle(t("watchonly.watch_an_offline_phone"));
  const id = useId();
  const client = useQueryClient();
  const navigate = useNavigate();
  const announce = useAnnounce();
  const collector = useRef(new FrameCollector(WATCH_FRAME_PREFIX));
  const [progress, setProgress] = useState<{ read: number; total: number | null }>({ read: 0, total: null });
  const [scanning, setScanning] = useState(false);
  const [pasted, setPasted] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [read, setRead] = useState<{ frames: string[]; summary: WatchSummary } | null>(null);
  const [compared, setCompared] = useState(false);
  const [busy, setBusy] = useState(false);

  const restart = () => {
    collector.current = new FrameCollector(WATCH_FRAME_PREFIX);
    setProgress({ read: 0, total: null });
    setRead(null);
    setCompared(false);
    setError(null);
  };
  const check = async (frames: string[]) => {
    const summary = await wallet.decodeWatchFrames(frames);
    setRead({ frames, summary });
    setScanning(false);
    announce(t("watchonly.export_read"));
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
      check(c.frames()).catch((e: unknown) => {
        restart();
        setError(errorText(e));
      });
    }
  };
  const submitPaste = async (e: FormEvent) => {
    e.preventDefault();
    restart();
    const frames = framesIn(pasted, WATCH_FRAME_PREFIX);
    if (!frames) {
      setError(t("frames.not_a_watch_export_frame_ltrw"));
      return;
    }
    try {
      await check(frames);
      setPasted("");
    } catch (err) {
      setError(errorText(err));
    }
  };
  const create = async () => {
    if (!read) return;
    setBusy(true);
    setError(null);
    try {
      await wallet.createWatchOnly(read.frames);
      announce(t("watchonly.wallet_made"));
      await client.invalidateQueries();
      void navigate("/");
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  return (
    <div className="stack">
      <div className="page-head">
        <h1>{t("watchonly.watch_an_offline_phone")}</h1>
        <p className="lede measure">{t("watchonly.lede")}</p>
      </div>
      <ol className="steps">
        <li>{t("watchonly.step_phone")}</li>
        <li>{t("watchonly.step_read")}</li>
        <li>{t("watchonly.step_compare")}</li>
      </ol>
      {!read && (
        <Panel className="flow-plate">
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
            {scanning && <QrScanner onText={onFrame} label={t("watchonly.camera_view")} />}
            <p aria-live="polite" role="status">
              {progress.total !== null ? t("transfer.read_read_of_total_frames", { read: progress.read, count: progress.total }) : ""}
            </p>
            <form className="form" onSubmit={(e) => void submitPaste(e)} noValidate>
              <Field id={`${id}-paste`} label={t("watchonly.or_paste_the_frames")} hint={t("watchonly.frames_hint")} error={error}>
                {(p) => <textarea {...p} rows={4} autoComplete="off" spellCheck={false} value={pasted} onChange={(e) => setPasted(e.target.value)} />}
              </Field>
              <div className="actions">
                <button type="submit" className="button-secondary" disabled={!pasted.trim()}>
                  {t("watchonly.read_the_export")}
                </button>
              </div>
            </form>
          </div>
        </Panel>
      )}
      {read && (
        <Card title={t("watchonly.what_the_phone_shows")}>
          <div className="stack">
            <WatchSummaryLedger summary={read.summary} />
            <label className="check">
              <input type="checkbox" checked={compared} onChange={(e) => setCompared(e.target.checked)} disabled={busy} />
              <span>{t("watchonly.i_compared")}</span>
            </label>
            {error && (
              <p className="field-error" role="alert">
                {error}
              </p>
            )}
            <div className="actions">
              <button type="button" className="key-tag" onClick={() => void create()} disabled={busy || !compared} aria-busy={busy || undefined}>
                {t("watchonly.make_the_watch_only_wallet")}
              </button>
              <button type="button" className="button-quiet" onClick={restart} disabled={busy}>
                {t("watchonly.read_again")}
              </button>
            </div>
            <p className="hint">{t("watchonly.more_keys_later")}</p>
          </div>
        </Card>
      )}
      <p>
        <Link to="/">{t("signer.back_to_the_start")}</Link>
      </p>
    </div>
  );
}
