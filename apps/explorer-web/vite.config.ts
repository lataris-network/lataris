import { pwaPluginOptions } from "@ltr/ui-kit/pwa-config";
import react from "@vitejs/plugin-react";
import { VitePWA } from "vite-plugin-pwa";
import { defineConfig } from "vitest/config";

// `pnpm dev` proxies the API to a running ltr-explorer (regtest by default). The build adds the web app
// manifest and a service worker that keeps the shell only (the kit's pwa-config.ts): the API is never cached.
export default defineConfig({
  plugins: [react(), VitePWA(pwaPluginOptions("explorer"))],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
  },
  server: {
    proxy: { "/api": process.env.LTR_EXPLORER_API ?? "http://127.0.0.1:47535" },
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
