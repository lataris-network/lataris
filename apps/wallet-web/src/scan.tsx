import { useEffect, useRef, useState } from "react";
import { t as tr } from "./i18n/t";

// Reading QR codes with the camera (getUserMedia). The browser's own BarcodeDetector is used where it
// exists; elsewhere ZXing's pure-JavaScript decoder (./qrdecode) is loaded on first use. Nothing
// leaves the page: frames are read locally and handed to `onText`.

interface Detector {
  detect(source: CanvasImageSource): Promise<{ rawValue: string }[]>;
}

type DetectorClass = new (options: { formats: string[] }) => Detector;

async function nativeDetector(): Promise<Detector | null> {
  const D = (globalThis as { BarcodeDetector?: DetectorClass & { getSupportedFormats?: () => Promise<string[]> } })
    .BarcodeDetector;
  if (!D) return null;
  try {
    const formats = (await D.getSupportedFormats?.()) ?? [];
    return formats.includes("qr_code") ? new D({ formats: ["qr_code"] }) : null;
  } catch {
    return null;
  }
}

/** Whether this browser can use a camera at all (a secure context with mediaDevices). */
export function cameraAvailable(): boolean {
  return typeof navigator !== "undefined" && !!navigator.mediaDevices?.getUserMedia;
}

/** Stop every track of a camera stream. */
export function stopStream(stream: Pick<MediaStream, "getTracks"> | null): void {
  for (const t of stream?.getTracks() ?? []) t.stop();
}

/**
 * Open the camera with `open`, unless the scanner was closed while the browser asked for
 * permission (`closed()` true once the promise settles): then the new stream is stopped at once
 * and `null` returned, so no camera stays on without a scanner.
 */
export async function openCamera<S extends Pick<MediaStream, "getTracks">>(
  open: () => Promise<S>,
  closed: () => boolean,
): Promise<S | null> {
  const stream = await open();
  if (closed()) {
    stopStream(stream);
    return null;
  }
  return stream;
}

/** A camera view that reports every QR code text it reads. Stops the camera when unmounted. */
export function QrScanner({ onText, label }: { onText: (text: string) => void; label: string }) {
  const video = useRef<HTMLVideoElement>(null);
  const [error, setError] = useState<string | null>(null);
  const report = useRef(onText);
  report.current = onText;

  useEffect(() => {
    let stream: MediaStream | null = null;
    let timer: number | undefined;
    let stopped = false;
    const canvas = document.createElement("canvas");
    const stop = () => {
      stopStream(stream);
      stream = null;
    };
    const start = async () => {
      try {
        stream = await openCamera(
          () => navigator.mediaDevices.getUserMedia({ video: { facingMode: "environment" }, audio: false }),
          () => stopped,
        );
      } catch {
        setError(tr("scan.the_camera_could_not_be_opened"));
        return;
      }
      if (!stream) return;
      if (!video.current) {
        stop();
        return;
      }
      video.current.srcObject = stream;
      await video.current.play().catch(() => undefined);
      let native: Detector | null;
      let fallback: typeof import("./qrdecode").decodeQr | null;
      try {
        native = await nativeDetector();
        fallback = native ? null : (await import("./qrdecode")).decodeQr;
      } catch {
        // No way to read the codes: the camera goes off rather than run unseen.
        stop();
        setError(tr("scan.the_qr_code_reader_could_not"));
        return;
      }
      if (stopped) return;
      let last = "";
      const tick = async () => {
        const v = video.current;
        if (stopped || !v) return;
        if (v.readyState >= 2 && v.videoWidth > 0) {
          let text: string | null = null;
          if (native) {
            text = (await native.detect(v).catch(() => []))[0]?.rawValue ?? null;
          } else if (fallback) {
            canvas.width = v.videoWidth;
            canvas.height = v.videoHeight;
            const ctx = canvas.getContext("2d", { willReadFrequently: true });
            if (ctx) {
              ctx.drawImage(v, 0, 0);
              const img = ctx.getImageData(0, 0, canvas.width, canvas.height);
              text = fallback(img.data, img.width, img.height);
            }
          }
          // The same frame is shown for a while: report it once until another is read.
          if (text && text !== last) {
            last = text;
            report.current(text);
          }
        }
        timer = window.setTimeout(() => void tick(), 120);
      };
      void tick();
    };
    void start();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      stop();
    };
  }, []);

  return (
    <div className="scanner">
      {error ? (
        <p role="alert">{error}</p>
      ) : (
        // A live picture of what the camera sees; it carries no information of its own.
        <video ref={video} className="scanner-video" muted playsInline aria-label={label} />
      )}
    </div>
  );
}
