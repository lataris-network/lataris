import { manifestFor } from "@ltr/ui-kit/pwa-config";
import react from "@vitejs/plugin-react";
import type { Plugin } from "vite";
import { defineConfig } from "vitest/config";

/** The web app manifest (the kit's pwa-config.ts) as manifest.webmanifest, linked from the page. The faucet
 * has its icons and manifest and no service worker: a page that asks for coins has nothing to keep offline. */
function webManifest(): Plugin {
  return {
    name: "ltr-web-manifest",
    apply: "build",
    generateBundle() {
      this.emitFile({ type: "asset", fileName: "manifest.webmanifest", source: `${JSON.stringify(manifestFor("faucet"), null, 2)}\n` });
    },
    transformIndexHtml: () => [{ tag: "link", attrs: { rel: "manifest", href: "/manifest.webmanifest" }, injectTo: "head" }],
  };
}

// `pnpm dev` proxies the API to a running ltr-faucet (devnet by default).
export default defineConfig({
  plugins: [react(), webManifest()],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
  },
  worker: {
    format: "es",
  },
  server: {
    proxy: { "/api": process.env.LTR_FAUCET_API ?? "http://127.0.0.1:47437" },
  },
  test: {
    include: ["src/**/*.test.ts"],
  },
});
