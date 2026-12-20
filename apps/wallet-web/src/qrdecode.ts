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

/**
 * The sizes a picture is tried at, in order: as it is, then two thirds, a half and a third of it. ZXing finds the
 * code of one camera picture at one size and misses it at another, most of all a dense code (an animated frame of
 * 300 to 500 bytes is 77 to 97 modules a side): of ten simulated camera pictures of 300-byte frames (a little
 * turned, in perspective, blurred, noisy, 1280 x 720; qrdecode.test.ts) it reads 8 as they are and all 10 at one
 * size or another. The smaller sizes cost a pass over the pixels each and are tried only when the size before
 * found nothing (a 1280 x 720 picture with no code costs about 25 ms in all on a laptop).
 */
export const SIZES: readonly number[] = [1, 2 / 3, 1 / 2, 1 / 3];

/** No size under this many pixels on its shorter side is tried: a code needs a few pixels to each module. */
const SMALLEST_SIDE = 160;

/**
 * A grey picture at `factor` (below 1) of its size: each new pixel is the mean of the area it covers, so a module's
 * edge is kept as a grey step and not dropped as a skipped row would drop it.
 */
export function shrink(
  grey: Uint8ClampedArray,
  width: number,
  height: number,
  factor: number,
): { grey: Uint8ClampedArray; width: number; height: number } {
  const w = Math.max(1, Math.floor(width * factor));
  const h = Math.max(1, Math.floor(height * factor));
  const out = new Uint8ClampedArray(w * h);
  for (let y = 0; y < h; y++) {
    const y0 = y / factor;
    const y1 = Math.min(height, (y + 1) / factor);
    for (let x = 0; x < w; x++) {
      const x0 = x / factor;
      const x1 = Math.min(width, (x + 1) / factor);
      let sum = 0;
      let area = 0;
      for (let yy = Math.floor(y0); yy < y1; yy++) {
        const wy = Math.min(y1, yy + 1) - Math.max(y0, yy);
        for (let xx = Math.floor(x0); xx < x1; xx++) {
          const wx = Math.min(x1, xx + 1) - Math.max(x0, xx);
          sum += (grey[yy * width + xx] ?? 0) * wx * wy;
          area += wx * wy;
        }
      }
      out[y * w + x] = area > 0 ? sum / area : 0;
    }
  }
  return { grey: out, width: w, height: h };
}

/** The text of the QR code in a grey picture, at this size only, or `null`. */
function read(grey: Uint8ClampedArray, width: number, height: number): string | null {
  try {
    const source = new RGBLuminanceSource(grey, width, height);
    return reader.decode(new BinaryBitmap(new HybridBinarizer(source))).getText();
  } catch {
    return null;
  } finally {
    reader.reset();
  }
}

/** The text of the QR code in an RGBA image, or `null` if none can be read at any of `sizes` (the {@link SIZES}). */
export function decodeQr(
  rgba: Uint8ClampedArray,
  width: number,
  height: number,
  sizes: readonly number[] = SIZES,
): string | null {
  if (width <= 0 || height <= 0 || rgba.length < width * height * 4) return null;
  const grey = luminance(rgba, width, height);
  for (const factor of sizes) {
    if (factor === 1) {
      const text = read(grey, width, height);
      if (text !== null) return text;
      continue;
    }
    if (Math.min(width, height) * factor < SMALLEST_SIDE) break;
    const small = shrink(grey, width, height, factor);
    const text = read(small.grey, small.width, small.height);
    if (text !== null) return text;
  }
  return null;
}
