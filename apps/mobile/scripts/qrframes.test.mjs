// node --test apps/mobile/scripts/qrframes.test.mjs   (after `pnpm install`: it uses the web wallet's uqr and ZXing)
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { modulesFromSvg, pageDecoder, readSvg } from "./qrframes.mjs";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const uqr = path.join(repo, "apps/wallet-web/node_modules/uqr/dist/index.mjs");
const installed = fs.existsSync(uqr) && fs.existsSync(path.join(repo, "apps/wallet-web/node_modules/@zxing/library"));

/** What qr.tsx's `qrModules` and `QrCode` put in the page for `text`: the view box and the path. */
async function drawn(text) {
  const { encode } = await import(pathToFileURL(uqr).href);
  const qr = encode(text, { ecc: "M", border: 2 });
  let d = "";
  qr.data.forEach((row, y) => row.forEach((on, x) => {
    if (on) d += `M${x} ${y}h1v1h-1z`;
  }));
  return { viewBox: `0 0 ${qr.size} ${qr.size}`, d };
}

let seed = 1;
/** A frame as the export makes them: a prefix, three numbers and 1,000 bytes of base32 (apps/wallet-web/src/frames.ts). */
const frame = (n, length = 1600) => `LTRW/${n}/200/0A1B2C3D/${Array.from({ length }, () => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[(seed = (seed * 1103515245 + 12345) & 0x7fffffff) % 32]).join("")}`;

test("the modules of a drawn code come back as drawn", { skip: !installed }, async () => {
  const { viewBox, d } = await drawn(frame(3));
  const { size, dark } = modulesFromSvg(viewBox, d);
  assert.equal(`0 0 ${size} ${size}`, viewBox);
  assert.equal(dark.reduce((n, x) => n + x, 0), (d.match(/M/g) ?? []).length);
});

test("the page's decoder reads the frames of an export and of a payment from their drawings", { skip: !installed }, async () => {
  const decodeQr = await pageDecoder(repo);
  const texts = [frame(1), frame(200), `LTRP/2/7/0A1B2C3D/${"MFRGGZDFMZTWQ2LKNNWG23TPOBYXE43UOV3HO6DZPI".repeat(20)}`];
  for (let n = 2; n < 40; n++) texts.push(frame(n, 1500 + ((n * 37) % 200)), frame(n, 100 + n * 40));
  for (const text of texts) {
    const { viewBox, d } = await drawn(text);
    assert.equal(readSvg(decodeQr, viewBox, d), text);
  }
});

test("what is not a drawing of modules is refused, not read as a blank", () => {
  assert.throws(() => modulesFromSvg("0 0 21 22", "M1 1h1v1h-1z"), /view box/);
  assert.throws(() => modulesFromSvg("0 0 10 10", "M1 1h1v1h-1z"), /view box/);
  assert.throws(() => modulesFromSvg("0 0 21 21", ""), /not a module/);
  assert.throws(() => modulesFromSvg("0 0 21 21", "M1 1h1v1h-1zM2 2"), /not a module/);
  assert.throws(() => modulesFromSvg("0 0 21 21", "M30 1h1v1h-1z"), /outside/);
});
