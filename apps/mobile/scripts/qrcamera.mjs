// node apps/mobile/scripts/qrcamera.mjs [PICTURES]      (after `pnpm install`; default 24 pictures a row)
//
// How often the wallet page's QR decoder for cameras without BarcodeDetector (apps/wallet-web/src/qrdecode.ts) reads
// an animated code's frame from a camera's picture of it. The camera is simulated: the code takes 65 to 90 % of the
// picture's height, a little off centre, turned by up to 4 degrees, in a slight perspective, blurred by one or two
// passes of a 3 x 3 mean, under uneven light, with noise. The frames are of 300 bytes (the Transfer page's), 500 and
// 1,000 bytes (the offline signer's export), in pictures of 640 x 480 (what a browser gives a page that asks no size), 1280 x 720 and 1920 x 1080. Each row says how many
// pictures were read as they are, and how many at one of the sizes the decoder tries.
//
// A simulation is not a camera, a screen and a room: the numbers compare frame sizes and decoder settings, they do
// not promise what a given webcam reads (docs/KNOWN_ISSUES.md, "Wallet").
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { pageDecoder } from "./qrframes.mjs";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const { encode } = await import(pathToFileURL(path.join(repo, "apps/wallet-web/node_modules/uqr/dist/index.mjs")).href);
const decodeQr = await pageDecoder(repo);

let seed = 20261220;
const rnd = () => (seed = (seed * 1103515245 + 12345) & 0x7fffffff) / 0x7fffffff;
const frame = (n, bytes) =>
  `LTRW/${n}/200/0A1B2C3D/${Array.from({ length: Math.round((bytes * 8) / 5) }, () => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[Math.floor(rnd() * 32) % 32]).join("")}`;

/** The camera's picture of `text`'s code, `width` x `height`, grey in RGBA. */
function photograph(text, width, height, blur) {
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
          if (mx >= 0 && my >= 0 && mx < n && my < n) sum += qr.data[my][mx] ? 25 : 235;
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
        for (let dy = -1; dy <= 1; dy++) for (let dx = -1; dx <= 1; dx++) sum += grey[(y + dy) * width + x + dx];
        out[y * width + x] = sum / 9;
      }
    }
    grey = out;
  }
  const rgba = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const light = grey[y * width + x] * (0.875 + (0.25 * x) / width) + (rnd() - 0.5) * 12;
      const o = (y * width + x) * 4;
      rgba[o] = light;
      rgba[o + 1] = light;
      rgba[o + 2] = light;
      rgba[o + 3] = 255;
    }
  }
  return { rgba, modules: n };
}

const pictures = Number(process.argv[2] ?? 24);
let wrong = 0;
for (const [width, height] of [[640, 480], [1280, 720], [1920, 1080]]) {
  for (const bytes of [300, 500, 1000]) {
    let full = 0;
    let any = 0;
    let modules = 0;
    for (let i = 1; i <= pictures; i++) {
      const text = frame(i, bytes);
      const shot = photograph(text, width, height, 1 + (i % 2));
      modules = shot.modules;
      const alone = decodeQr(shot.rgba, width, height, [1]);
      const got = decodeQr(shot.rgba, width, height);
      if (alone === text) full++;
      if (got === text) any++;
      if ((alone !== null && alone !== text) || (got !== null && got !== text)) wrong++;
    }
    console.log(`${width} x ${height}, ${bytes}-byte frames (${modules} modules): ${full} of ${pictures} as they are, ${any} of ${pictures} at some size`);
  }
}
console.log(wrong === 0 ? "no picture was read as another text" : `${wrong} pictures were read as ANOTHER TEXT`);
process.exit(wrong === 0 ? 0 : 1);
