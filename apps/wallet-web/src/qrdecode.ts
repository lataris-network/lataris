import { BinaryBitmap, HybridBinarizer, QRCodeReader, RGBLuminanceSource } from "@zxing/library";

// The QR code reader for browsers without BarcodeDetector (Firefox, Safari): ZXing's decoder in
// pure JavaScript (@zxing/library), which runs under the page's Content-Security-Policy (no
// WebAssembly, no eval). It is loaded only when needed. Camera frames are attacker-controlled
// input: any failure to read one is "no code", never an error.

/** The grey level of each RGBA pixel, (r + 2g + b) / 4, one byte per pixel. */
export function luminance(rgba: Uint8ClampedArray, width: number, height: number): Uint8ClampedArray {
  const out = new Uint8ClampedArray(width * height);
  for (let i = 0; i < out.length; i++) {
    const o = i * 4;
    out[i] = ((rgba[o] ?? 0) + 2 * (rgba[o + 1] ?? 0) + (rgba[o + 2] ?? 0)) >> 2;
  }
  return out;
}

const reader = new QRCodeReader();

/** The text of the QR code in an RGBA image, or `null` if none can be read. */
export function decodeQr(rgba: Uint8ClampedArray, width: number, height: number): string | null {
  if (width <= 0 || height <= 0 || rgba.length < width * height * 4) return null;
  try {
    const source = new RGBLuminanceSource(luminance(rgba, width, height), width, height);
    return reader.decode(new BinaryBitmap(new HybridBinarizer(source))).getText();
  } catch {
    return null;
  } finally {
    reader.reset();
  }
}
