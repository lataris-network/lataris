// Gate 0 (ADR 0021): time an unlock at the wallet's default Argon2id cost in headless Chromium.
//
//   node tests/wasm/harness/run.mjs <dir> [runs]
//
// <dir> holds index.html, worker.js and pkg/ (wasm-bindgen --target web output); scripts/wasm_check.sh
// --timing prepares it. Serves it on loopback, runs the worker, prints one JSON line, and exits 1
// if anything failed. Playwright comes from the web wallet's own dev dependencies.
import { createReadStream, existsSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dir = path.resolve(process.argv[2] ?? "");
const runs = Number(process.argv[3] ?? 5);
if (!existsSync(path.join(dir, "index.html")) || !existsSync(path.join(dir, "pkg"))) {
  console.error(`run.mjs: ${dir} has no index.html and pkg/ (run scripts/wasm_check.sh --timing)`);
  process.exit(2);
}
const { chromium } = createRequire(path.join(root, "apps/wallet-web/package.json"))("@playwright/test");

const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const server = createServer((req, res) => {
  const file = path.join(dir, path.normalize(new URL(req.url, "http://x").pathname));
  if (!file.startsWith(dir + path.sep) || !existsSync(file) || !statSync(file).isFile()) {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(200, { "content-type": types[path.extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(res);
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const url = `http://127.0.0.1:${server.address().port}/index.html?runs=${runs}`;

const browser = await chromium.launch();
let out;
try {
  const page = await browser.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await page.goto(url);
  const result = await page.evaluate(() => window.gate0);
  const sorted = [...(result.unlockMs ?? [])].sort((a, b) => a - b);
  const ms = (x) => Math.round(x);
  out = {
    ok: result.ok === true && result.wrongRefused === true && result.methods > 0 && errors.length === 0,
    browser: `chromium ${browser.version()} (headless)`,
    cpu: os.cpus()[0]?.model ?? "unknown",
    params: "Argon2id m=65536 KiB t=3 p=1 (KdfParams::DEFAULT)",
    runs: sorted.length,
    unlock_p50_ms: sorted.length ? ms(sorted[Math.floor((sorted.length - 1) / 2)]) : null,
    unlock_min_ms: sorted.length ? ms(sorted[0]) : null,
    unlock_max_ms: sorted.length ? ms(sorted[sorted.length - 1]) : null,
    seal_ms: result.sealMs != null ? ms(result.sealMs) : null,
    wasm_memory_mib: result.wasmMemoryBytes != null ? +(result.wasmMemoryBytes / 2 ** 20).toFixed(1) : null,
    wallet_methods: result.methods ?? null,
    pq: result.pq ?? null,
    pq_ms: result.pqMs != null ? ms(result.pqMs) : null,
    wrong_password_refused: result.wrongRefused ?? false,
    error: result.error ?? (errors.length ? errors.join("; ") : undefined),
  };
} finally {
  await browser.close();
  server.close();
}
console.log(JSON.stringify(out));
process.exit(out.ok ? 0 : 1);
