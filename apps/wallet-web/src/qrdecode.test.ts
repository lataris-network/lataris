import { encode } from "uqr";
import { describe, expect, it } from "vitest";
import { decodeQr, luminance } from "./qrdecode";

/** A QR code drawn as an RGBA image, `scale` pixels per module, black on white. */
function draw(text: string, scale: number): { rgba: Uint8ClampedArray; size: number } {
  const qr = encode(text, { ecc: "M", border: 4 });
  const size = qr.size * scale;
  const rgba = new Uint8ClampedArray(size * size * 4).fill(255);
  qr.data.forEach((row, y) =>
    row.forEach((dark, x) => {
      if (!dark) return;
      for (let dy = 0; dy < scale; dy++)
        for (let dx = 0; dx < scale; dx++) {
          const o = ((y * scale + dy) * size + x * scale + dx) * 4;
          rgba[o] = 0;
          rgba[o + 1] = 0;
          rgba[o + 2] = 0;
        }
    }),
  );
  return { rgba, size };
}

describe("the QR code reader without BarcodeDetector", () => {
  it("reads a frame of an animated PSLT code", () => {
    const frame = `LTRP/2/7/0A1B2C3D/${"MFRGGZDFMZTWQ2LKNNWG23TPOBYXE43UOV3HO6DZPI".repeat(4)}`;
    const { rgba, size } = draw(frame, 4);
    expect(decodeQr(rgba, size, size)).toBe(frame);
  });

  it("finds nothing in a blank picture or a wrong size, without throwing", () => {
    const blank = new Uint8ClampedArray(64 * 64 * 4).fill(255);
    expect(decodeQr(blank, 64, 64)).toBeNull();
    expect(decodeQr(blank, 0, 0)).toBeNull();
    expect(decodeQr(blank, 65, 65)).toBeNull();
    const noise = new Uint8ClampedArray(64 * 64 * 4).map((_, i) => (i * 7919) % 256);
    expect(decodeQr(noise, 64, 64)).toBeNull();
  });

  it("weighs green twice", () => {
    expect(Array.from(luminance(new Uint8ClampedArray([255, 255, 255, 255, 0, 0, 0, 255, 4, 8, 12, 255]), 3, 1))).toEqual([
      255, 0, 8,
    ]);
  });
});
