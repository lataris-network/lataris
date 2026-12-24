import { encode } from "uqr";

/** A QR code's dark modules as one SVG path, with a quiet zone of 4 modules (the QR standard's), or `null`
 * when `text` does not fit in a QR code (about 2,300 bytes at error correction level M). */
export function qrModules(text: string): { size: number; path: string } | null {
  let qr: ReturnType<typeof encode>;
  try {
    qr = encode(text, { ecc: "M", border: 4 });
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

/** A QR code as inline SVG: black modules on white in both colour schemes, as scanners need, `label` as its
 * accessible name. A text that does not fit gets `fallback` instead. */
export function QrCode({ text, label, fallback }: { text: string; label: string; fallback: string }) {
  const qr = qrModules(text);
  if (!qr) return <p className="notice qr-none">{fallback}</p>;
  const n = qr.size;
  return (
    <svg className="qr" role="img" aria-label={label} viewBox={`0 0 ${n} ${n}`} width={n * 6} height={n * 6} shapeRendering="crispEdges">
      <rect width={n} height={n} fill="#fff" />
      <path d={qr.path} fill="#000" />
    </svg>
  );
}
