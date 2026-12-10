import { pwaPluginOptions } from "@ltr/ui-kit/pwa-config";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";
import { VitePWA } from "vite-plugin-pwa";
import { defineConfig } from "vitest/config";
import { devProxy } from "./dev-proxy.ts";

// The SDK is used from its TypeScript source here (the workspace's `ltr-source` condition), so the
// app and its tests need no SDK build. The server (server/src) is compiled by tsc against the SDK's
// built output, which `pnpm -r run build` makes first.
const sdk = (file: string) => fileURLToPath(new URL(`../../packages/sdk/src/${file}`, import.meta.url));

// The build adds the web app manifest and a service worker that keeps the shell only (the kit's
// pwa-config.ts): the server's API (/api/session, /api/rpc) is never cached.
export default defineConfig({
  plugins: [react(), VitePWA(pwaPluginOptions("pos"))],
  resolve: {
    alias: [
      { find: /^@ltr\/sdk$/, replacement: sdk("index.ts") },
      { find: /^@ltr\/sdk\/node$/, replacement: sdk("node.ts") },
    ],
  },
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
  },
  server: {
    // `pnpm dev` talks to a running POS server (regtest by default); see dev-proxy.ts.
    proxy: devProxy(process.env.LTR_POS_API ?? "http://127.0.0.1:47538"),
  },
  test: {
    include: ["src/**/*.test.ts", "server/src/**/*.test.ts", "dev-proxy.test.ts"],
    environment: "node",
  },
});
