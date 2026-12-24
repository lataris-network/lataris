import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// The page is served by ltr-walletd under a strict Content-Security-Policy (script-src 'self', style-src
// 'self', font-src 'self', no inline anything): the build writes one script, one style sheet and the fonts as
// files under /assets, with content hashes in their names, and inlines nothing (assetsInlineLimit 0: a font
// as a data: URL would be refused).
// `pnpm dev` proxies the API to a running ltr-walletd pay listener.
export default defineConfig({
  plugins: [react()],
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
    assetsInlineLimit: 0,
    cssCodeSplit: false,
    modulePreload: { polyfill: false },
  },
  server: {
    proxy: { "/api": process.env.LTR_PAY_API ?? "http://127.0.0.1:47336" },
  },
  test: {
    include: ["src/**/*.test.{ts,tsx}"],
  },
});
