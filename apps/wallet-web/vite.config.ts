import react from "@vitejs/plugin-react";
import { VitePWA } from "vite-plugin-pwa";
import { defineConfig } from "vitest/config";
import { walletPwaOptions } from "./src/pwa.ts";

// `pnpm dev` proxies the API to a running ltr-walletd (regtest by default). Sign in with
// `ltr-wallet-cli weburl`, replacing its origin with the dev server's. The build adds the web app manifest
// and a service worker that keeps the shell only (src/pwa.ts, from the kit's pwa-config.ts): the wallet's
// API is never cached nor answered by the worker.
export default defineConfig({
  plugins: [react(), VitePWA(walletPwaOptions())],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
  },
  server: {
    proxy: { "/api": process.env.LTR_WALLETD ?? "http://127.0.0.1:47534" },
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
