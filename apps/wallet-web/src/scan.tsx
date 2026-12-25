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

/**
 * What the scanner asks the camera for: the one facing away, at 1280 x 720 where it has that. A browser asked for no
 * size gives 640 x 480, too few pixels for the dense codes of an animated frame (of simulated camera pictures of
 * 500-byte frames, apps/mobile/scripts/qrcamera.mjs, about half as many are read). "ideal" never makes a camera
 * unusable: one without that size gives its nearest.
 */
export const CAMERA_CONSTRAINTS: MediaStreamConstraints = {
  video: { facingMode: "environment", width: { ideal: 1280 }, height: { ideal: 720 } },
  audio: false,
};

/** Why the camera did not open: the person or the system refused it, or there is none to use just now. */
export type CameraFault = "refused" | "unavailable";

/**
 * Sort a getUserMedia failure. `NotAllowedError` and `SecurityError` are a refusal (by the person, by a
 * permission switched off in the settings, or by an app that may not use the camera); everything else
 * (no camera, one in use by another app, one that cannot give a picture) is "unavailable".
 */
export function cameraFault(error: unknown): CameraFault {
  const name = (error as { name?: unknown } | null)?.name;
  return name === "NotAllowedError" || name === "SecurityError" || name === "PermissionDeniedError"
    ? "refused"
    : "unavailable";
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
  // Counts the tries: "Try again" asks for the camera once more.
  const [attempt, setAttempt] = useState(0);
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
          () => navigator.mediaDevices.getUserMedia(CAMERA_CONSTRAINTS),
          () => stopped,
        );
      } catch (e) {
        if (stopped) return;
        setError(
          cameraFault(e) === "refused" ? tr("scan.camera_access_was_refused") : tr("scan.no_camera_could_be_used"),
        );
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
  }, [attempt]);

  return (
    <div className="scanner">
      {error ? (
        <div role="alert">
          <p>{error}</p>
          <button
            type="button"
            className="button-secondary"
            onClick={() => {
              setError(null);
              setAttempt((n) => n + 1);
            }}
          >
            {tr("scan.try_again")}
          </button>
        </div>
      ) : (
        // A live picture of what the camera sees; it carries no information of its own.
        <video ref={video} className="scanner-video" muted playsInline aria-label={label} />
      )}
    </div>
  );
}
