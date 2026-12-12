// The vault's worker for the browser build (VITE_WALLET_BACKEND=browser), pinned by hash.
//
// At the start of the build this plugin builds src/vault/worker.ts into one self-contained ES module (with the
// wallet core's wasm-bindgen glue from `wasmDir`, made by scripts/build-wallet-wasm.sh), emits it and the
// core's wasm under vault/ with content-hashed names, and exposes to the page the module
// `virtual:vault-integrity`: `WORKER_URL` and `WORKER_SHA384` (base64). The page fetches the worker, checks its
// SHA-384 against that constant (the page's bundle is itself SRI-checked) and starts it from a Blob URL; the
// worker checks the wasm against `__VAULT_WASM_SHA384__`, built into it the same way.
//
// Outside the browser build the module exists with empty values, so the walletd build resolves it and never
// uses it (the browser code is not reached there).

import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { build, type Plugin, type Rollup } from "vite";

const VIRTUAL = "virtual:vault-integrity";
const RESOLVED = `\0${VIRTUAL}`;
const GLUE = "ltr_wallet_web.js";
const WASM = "ltr_wallet_web_bg.wasm";

/** The export only the regtest core (`build-wallet-wasm.sh --test-net`) has: its test hooks must never ship. */
export const TEST_CORE_MARKER = "ltr_test_net_build";
/** Set to 1 to build with the regtest core on purpose: the end-to-end tests (playwright.browser.config.ts). */
const ALLOW_TEST_CORE = "LTR_WALLET_TEST_CORE";

/** Throws when `wasm` is the regtest core and the build did not ask for it. */
export function refuseTestCore(wasm: Uint8Array, env: Record<string, string | undefined> = process.env): void {
  if (env[ALLOW_TEST_CORE] === "1") return;
  if (Buffer.from(wasm).includes(TEST_CORE_MARKER)) {
    throw new Error(`the wallet core is the regtest core (it exports ${TEST_CORE_MARKER}): build the release core with scripts/build-wallet-wasm.sh, or set ${ALLOW_TEST_CORE}=1 for the end-to-end tests`);
  }
}

const sha384 = (b: Uint8Array | string) => createHash("sha384").update(b).digest("base64");
const short = (b: Uint8Array | string) => createHash("sha256").update(b).digest("hex").slice(0, 12);

export interface VaultWorkerOptions {
  /** The core's wasm-bindgen output (`--target web`); `null` outside the browser build. */
  wasmDir: string | null;
  /** apps/wallet-web. */
  root: string;
}

export function vaultWorker(opts: VaultWorkerOptions): Plugin {
  let module = `export const WORKER_URL = ""; export const WORKER_SHA384 = "";`;
  return {
    name: "lataris-vault-worker",
    async buildStart() {
      if (!opts.wasmDir) return;
      const glue = path.join(opts.wasmDir, GLUE);
      const wasmPath = path.join(opts.wasmDir, WASM);
      if (!existsSync(glue) || !existsSync(wasmPath)) {
        this.error(`the wallet core is not built in ${opts.wasmDir}: run scripts/build-wallet-wasm.sh first`);
      }
      const wasm = readFileSync(wasmPath);
      try {
        refuseTestCore(wasm);
      } catch (e) {
        this.error((e as Error).message);
      }
      const wasmFile = `vault/core-${short(wasm)}.wasm`;
      const out = (await build({
        configFile: false,
        logLevel: "warn",
        root: opts.root,
        resolve: { alias: { "virtual:ltr-wallet-core": glue } },
        define: {
          __VAULT_WASM_URL__: JSON.stringify(`/${wasmFile}`),
          __VAULT_WASM_SHA384__: JSON.stringify(sha384(wasm)),
        },
        build: {
          write: false,
          target: "es2022",
          minify: true,
          sourcemap: false,
          modulePreload: false,
          copyPublicDir: false,
          rollupOptions: {
            input: path.join(opts.root, "src/vault/worker.ts"),
            output: { format: "es", entryFileNames: "worker.js", inlineDynamicImports: true },
          },
        },
      })) as Rollup.RollupOutput | Rollup.RollupOutput[];
      const outputs = Array.isArray(out) ? out : [out];
      const chunk = outputs
        .flatMap((o) => o.output)
        .find((o): o is Rollup.OutputChunk => o.type === "chunk" && o.isEntry);
      if (!chunk) this.error("the vault worker did not build");
      const code = chunk.code;
      const workerFile = `vault/worker-${short(code)}.js`;
      this.emitFile({ type: "asset", fileName: workerFile, source: code });
      this.emitFile({ type: "asset", fileName: wasmFile, source: wasm });
      module = `export const WORKER_URL = ${JSON.stringify(`/${workerFile}`)}; export const WORKER_SHA384 = ${JSON.stringify(sha384(code))};`;
    },
    transformIndexHtml(html) {
      // The walletd page's description speaks of a wallet service of your own; this one is in the browser.
      if (!opts.wasmDir) return html;
      return html.replace(
        /<meta name="description" content="[^"]*" \/>/,
        '<meta name="description" content="The Lataris wallet in your browser. Your keys are made and kept on this device." />',
      );
    },
    resolveId(id) {
      return id === VIRTUAL ? RESOLVED : null;
    },
    load(id) {
      return id === RESOLVED ? module : null;
    },
  };
}
