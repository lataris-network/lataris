import { encode } from "uqr";
import { t } from "./i18n/t";

/**
 * A QR code's dark modules as one SVG path, or `null` when `text` does not fit in a QR code (about
 * 2,300 bytes at error correction level M: a long label or message in non-Latin script can pass
 * that while the link itself is still valid).
 */
export function qrModules(text: string): { size: number; path: string } | null {
  let qr: ReturnType<typeof encode>;
  try {
    qr = encode(text, { ecc: "M", border: 2 });
  } catch {
    return null;
  }
  let path = "";
  qr.data.forEach((row, y) => {
    row.forEach((on, x) => {
      if (on) path += `M${x} ${y}h1v1h-1z`;
    });
  });
  return { size: qr.size, path };
}

/** A QR code as inline SVG (dark modules on white in either colour scheme, as scanners need),
 * with `label` as its accessible name. Text too long for a QR code gets a note instead. */
export function QrCode({ text, label, size = 224 }: { text: string; label: string; size?: number }) {
  const qr = qrModules(text);
  if (!qr) {
    return (
      <p className="notice qr-none">
        {t("qr.this_payment_link_is_too_long")}
      </p>
    );
  }
  const n = qr.size;
  return (
    <svg
      className="qr"
      role="img"
      aria-label={label}
      viewBox={`0 0 ${n} ${n}`}
      width={size}
      height={size}
      shapeRendering="crispEdges"
    >
      <rect width={n} height={n} fill="#fff" />
      <path d={qr.path} fill="#000" />
    </svg>
  );
}
