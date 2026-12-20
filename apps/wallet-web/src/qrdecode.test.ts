import { encode } from "uqr";
import { describe, expect, it } from "vitest";
import { decodeQr, luminance, shrink } from "./qrdecode";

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

/** A repeatable source of numbers in 0..1 (the pictures below are the same on every run). */
function numbers(seed: number): () => number {
  let s = seed;
  return () => (s = (s * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff;
}

/**
 * A camera's picture of a code on a screen, `width` x `height`, grey in RGBA: the code takes 65 to 90 % of the
 * height, a little off centre, turned by up to 4 degrees, seen in a slight perspective, blurred (one or two passes of
 * a 3 x 3 mean), under uneven light, with noise; around it the screen is light grey and the room is dark and uneven.
 */
function photograph(text: string, width: number, height: number, rnd: () => number, blur: number): Uint8ClampedArray {
  const qr = encode(text, { ecc: "M", border: 2 });
  const n = qr.size;
  const side = height * (0.65 + rnd() * 0.25);
  const cx = width / 2 + (rnd() - 0.5) * width * 0.1;
  const cy = height / 2 + (rnd() - 0.5) * height * 0.05;
  const turn = ((rnd() - 0.5) * 8 * Math.PI) / 180;
  const keystone = (rnd() - 0.5) * 0.12;
  const ca = Math.cos(turn);
  const sa = Math.sin(turn);
  let grey = new Float32Array(width * height);
  const SUB = 3;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      let sum = 0;
      for (let sy = 0; sy < SUB; sy++) {
        for (let sx = 0; sx < SUB; sx++) {
          const px = x + (sx + 0.5) / SUB - cx;
          const py = y + (sy + 0.5) / SUB - cy;
          let u = (ca * px + sa * py) / side;
          let v = (-sa * px + ca * py) / side;
          const k = 1 + keystone * u * 2;
          u /= k;
          v /= k;
          const mx = Math.floor((u + 0.5) * n);
          const my = Math.floor((v + 0.5) * n);
          if (mx >= 0 && my >= 0 && mx < n && my < n) sum += qr.data[my]?.[mx] ? 25 : 235;
          else if (Math.abs(u) > 0.62 || Math.abs(v) > 0.62) sum += 60 + 40 * Math.sin(x / 37) * Math.cos(y / 53);
          else sum += 200;
        }
      }
      grey[y * width + x] = sum / (SUB * SUB);
    }
  }
  for (let pass = 0; pass < blur; pass++) {
    const out = new Float32Array(width * height);
    for (let y = 1; y < height - 1; y++) {
      for (let x = 1; x < width - 1; x++) {
        let sum = 0;
        for (let dy = -1; dy <= 1; dy++) for (let dx = -1; dx <= 1; dx++) sum += grey[(y + dy) * width + x + dx] ?? 0;
        out[y * width + x] = sum / 9;
      }
    }
    grey = out;
  }
  const rgba = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const light = (grey[y * width + x] ?? 0) * (0.875 + (0.25 * x) / width) + (rnd() - 0.5) * 12;
      const o = (y * width + x) * 4;
      rgba[o] = light;
      rgba[o + 1] = light;
      rgba[o + 2] = light;
      rgba[o + 3] = 255;
    }
  }
  return rgba;
}

/** A frame as an animated code carries it: a prefix, three numbers, and `bytes` bytes as base32. */
function frameOf(n: number, bytes: number, rnd: () => number): string {
  const body = Array.from({ length: Math.round((bytes * 8) / 5) }, () => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[Math.floor(rnd() * 32) % 32]);
  return `LTRW/${n}/200/0A1B2C3D/${body.join("")}`;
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

  it("halves a picture by the mean of each area", () => {
    const grey = new Uint8ClampedArray([0, 100, 200, 100, 50, 150, 250, 150, 10, 20, 30, 40, 10, 20, 30, 40]);
    const half = shrink(grey, 4, 4, 0.5);
    expect([half.width, half.height]).toEqual([2, 2]);
    expect(Array.from(half.grey)).toEqual([75, 175, 15, 35]);
    const odd = shrink(new Uint8ClampedArray(9).fill(90), 3, 3, 2 / 3);
    expect([odd.width, odd.height, ...odd.grey]).toEqual([2, 2, 90, 90, 90, 90]);
  });

  it("reads camera pictures of dense frames, more of them by trying a picture at several sizes", { timeout: 120_000 }, () => {
    // Ten pictures as a 1280 x 720 camera makes them of 300-byte frames (77 modules a side, about 7 pixels each: the
    // size the Transfer page shows), then ten of 500-byte frames (97 modules, about 6 pixels). What comes out is the
    // frame's own text or nothing, never another text. The smaller sizes read pictures the full size alone misses.
    for (const [bytes, asItIs, atSomeSize] of [
      [300, 8, 10],
      [500, 7, 7],
    ] as const) {
      const rnd = numbers(20261220);
      let full = 0;
      let any = 0;
      for (let i = 1; i <= 10; i++) {
        const text = frameOf(i, bytes, rnd);
        const rgba = photograph(text, 1280, 720, rnd, 1 + (i % 2));
        const alone = decodeQr(rgba, 1280, 720, [1]);
        const got = decodeQr(rgba, 1280, 720);
        expect(alone === null || alone === text).toBe(true);
        expect(got === null || got === text).toBe(true);
        if (alone === text) {
          full++;
          expect(got).toBe(text);
        }
        if (got === text) any++;
      }
      // The counts measured when this was written; one picture of slack each, for another engine's arithmetic.
      expect(full, `${bytes}-byte frames as they are`).toBeGreaterThanOrEqual(asItIs - 1);
      expect(any, `${bytes}-byte frames at some size`).toBeGreaterThanOrEqual(atSomeSize - 1);
    }
  });

  it("weighs green twice", () => {
    expect(Array.from(luminance(new Uint8ClampedArray([255, 255, 255, 255, 0, 0, 0, 255, 4, 8, 12, 255]), 3, 1))).toEqual([
      255, 0, 8,
    ]);
  });
});
