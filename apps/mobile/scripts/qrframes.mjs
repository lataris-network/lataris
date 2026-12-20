// Reading the wallet page's QR codes back on the host (smoke.mjs, "the offline signer phase").
//
// The page draws a QR code as one SVG: a viewBox of `0 0 n n` and one path of dark modules, `M<x> <y>h1v1h-1z` each
// (apps/wallet-web/src/qr.tsx). That drawing is all a camera would see of it. Here the modules are drawn as pixels,
// with a quiet zone, and read by the page's own decoder for cameras without BarcodeDetector (apps/wallet-web/src/
// qrdecode.ts: ZXing), so what comes out is what the page's scanner would read from a clean picture of the screen.
// The camera, the screen's glare and the speed of an animated code are not part of it.

import path from "node:path";
import { pathToFileURL } from "node:url";

/** The dark modules of a QR code drawn by the page: its `viewBox` and the `d` of its path. Anything else is an error. */
export function modulesFromSvg(viewBox, d) {
  const box = /^0 0 (\d+) (\d+)$/.exec(viewBox ?? "");
  const size = box ? Number(box[1]) : 0;
  if (!box || box[1] !== box[2] || size < 21) throw new Error(`not the view box of a QR code: ${JSON.stringify(viewBox)}`);
  const dark = new Uint8Array(size * size);
  const module = /M(\d+) (\d+)h1v1h-1z/y;
  let at = 0;
  for (;;) {
    module.lastIndex = at;
    const m = module.exec(d ?? "");
    if (!m) break;
    const x = Number(m[1]);
    const y = Number(m[2]);
    if (x >= size || y >= size) throw new Error(`a module at ${x},${y} is outside a ${size} x ${size} code`);
    dark[y * size + x] = 1;
    at = module.lastIndex;
  }
  if (at === 0 || at !== (d ?? "").length) throw new Error(`the path holds something that is not a module, at ${at}`);
  return { size, dark };
}

/**
 * The modules as an RGBA picture, black on white, `scale` pixels to a module with `margin` modules of white around the
 * code on top of the page's own border (a scanner wants a quiet zone).
 */
export function render({ size, dark }, { scale = 2, margin = 4 } = {}) {
  const side = (size + 2 * margin) * scale;
  const rgba = new Uint8ClampedArray(side * side * 4).fill(255);
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      if (!dark[y * size + x]) continue;
      for (let dy = 0; dy < scale; dy++) {
        for (let dx = 0; dx < scale; dx++) {
          const o = (((y + margin) * scale + dy) * side + (x + margin) * scale + dx) * 4;
          rgba[o] = 0;
          rgba[o + 1] = 0;
          rgba[o + 2] = 0;
        }
      }
    }
  }
  return { rgba, side };
}

/**
 * The page's decoder (`decodeQr` of apps/wallet-web/src/qrdecode.ts), loaded as it is: Node runs the TypeScript file by
 * stripping its types, and its one import, @zxing/library, resolves from apps/wallet-web/node_modules (`pnpm install`).
 * Throws when either is missing; the caller says that the codes could not be read, not that they were wrong.
 */
export async function pageDecoder(repo) {
  const file = path.join(repo, "apps/wallet-web/src/qrdecode.ts");
  const { decodeQr } = await import(pathToFileURL(file).href);
  if (typeof decodeQr !== "function") throw new Error(`${file} has no decodeQr`);
  return decodeQr;
}

/**
 * Pixels to a module that ZXing finds a frame's code at, in the order tried. Its finder-pattern search skips rows by the
 * size of the picture, so a big, clean picture of a dense code (a frame of 1,000 bytes is a code of 125 to 133 modules) can fail
 * where a small one reads, at no fault of the code: on 14 such frames 2 pixels read all, 1 all, 3 twelve, 4 seven.
 * A camera makes a new picture of the screen every few milliseconds; here the same drawing is tried at each size.
 */
export const SCALES = [2, 1, 3];

/** The text of the QR code the page drew (`viewBox`, path `d`), or null when the decoder finds none at any size. */
export function readSvg(decodeQr, viewBox, d) {
  const modules = modulesFromSvg(viewBox, d);
  for (const scale of SCALES) {
    const { rgba, side } = render(modules, { scale });
    const text = decodeQr(rgba, side, side);
    if (text !== null) return text;
  }
  return null;
}
