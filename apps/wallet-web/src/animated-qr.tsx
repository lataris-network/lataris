import { useReducedMotion } from "@ltr/ui-kit";
import { useEffect, useState } from "react";
import { QrCode } from "./qr";
import { t as tr } from "./i18n/t";

/** How long each frame shows. */
export const FRAME_MS = 400;

/**
 * An animated QR code: `frames` shown one after another, round and round, for another device's
 * camera (SPEC [WAL-10]). It can be paused and stepped by hand; with reduced motion asked for it
 * starts paused.
 */
export function AnimatedQr({ frames, label }: { frames: string[]; label: string }) {
  const reduced = useReducedMotion();
  const [i, setI] = useState(0);
  const [playing, setPlaying] = useState(!reduced);
  const n = frames.length;
  useEffect(() => {
    if (!playing || n < 2) return;
    const t = window.setInterval(() => setI((x) => (x + 1) % n), FRAME_MS);
    return () => window.clearInterval(t);
  }, [playing, n]);
  const at = Math.min(i, n - 1);
  const text = frames[at];
  if (!text) return null;
  return (
    <div className="animated-qr">
      <QrCode text={text} label={tr("animatedqr.label_frame_v1_of_n", { label, v1: at + 1, n })} size={288} />
      <p className="hint">
        {tr("animatedqr.frame")}{at + 1}{tr("animatedqr.of")}{n}
      </p>
      {n > 1 && (
        <div className="actions">
          <button type="button" className="button-quiet" onClick={() => setPlaying(!playing)}>
            {playing ? tr("animatedqr.pause") : tr("animatedqr.play")}
          </button>
          {!playing && (
            <>
              <button type="button" className="button-quiet" onClick={() => setI((at + n - 1) % n)}>
                {tr("animatedqr.previous_frame")}
              </button>
              <button type="button" className="button-quiet" onClick={() => setI((at + 1) % n)}>
                {tr("animatedqr.next_frame")}
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}
