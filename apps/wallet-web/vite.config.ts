import path from "node:path";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { VitePWA } from "vite-plugin-pwa";
import { defineConfig } from "vitest/config";
import { walletPwaOptions } from "./src/pwa.ts";
import { browserManifest } from "./vite/manifest.ts";
import { pinnedServiceWorker } from "./vite/pinned-sw.ts";
import { sri } from "./vite/sri.ts";
import { vaultWorker } from "./vite/vault-integrity.ts";

const root = path.dirname(fileURLToPath(import.meta.url));
// The browser wallet (wallet.lataris.com): `VITE_WALLET_BACKEND=browser pnpm build` writes dist-browser/, with the
// wallet core in a worker (vite/vault-integrity.ts, after scripts/build-wallet-wasm.sh; LTR_WALLET_WASM_DIR picks
// another core, as the end-to-end tests' regtest one) and no vite-plugin-pwa (its own pinned service worker
// instead, and its web app manifest from vite/manifest.ts, so the page can be installed). Without it, the walletd build as before, into dist/.
const browser = process.env.VITE_WALLET_BACKEND === "browser";
const wasmDir = browser ? path.resolve(root, process.env.LTR_WALLET_WASM_DIR ?? "../../target/wallet-wasm/pkg") : null;

// `pnpm dev` proxies the API to a running ltr-walletd (regtest by default). Sign in with
// `ltr-wallet-cli weburl`, replacing its origin with the dev server's. The build adds the web app manifest
// and a service worker that keeps the shell only (src/pwa.ts, from the kit's pwa-config.ts): the wallet's
// API is never cached nor answered by the worker.
export default defineConfig({
  plugins: browser
    ? [
        react(),
        vaultWorker({ wasmDir, root }),
        browserManifest(),
        sri(),
        pinnedServiceWorker({ signersFile: path.resolve(root, "../../contrib/release-signers") }),
      ]
    : [react(), VitePWA(walletPwaOptions()), vaultWorker({ wasmDir: null, root })],
  build: {
    outDir: browser ? "dist-browser" : "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
    // The browser wallet's page runs under Integrity-Policy: a chunk loaded by import() carries no integrity
    // and would be refused, so its build is one script (plus the worker and the service worker).
    ...(browser ? { rollupOptions: { output: { inlineDynamicImports: true } } } : {}),
  },
  server: {
    proxy: { "/api": process.env.LTR_WALLETD ?? "http://127.0.0.1:47534" },
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
