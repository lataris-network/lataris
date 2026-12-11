import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// The desktop app's own screen. `tauri dev` serves it from this dev server; `tauri build` embeds
// `dist`. It talks only to the app over Tauri IPC, never to the network.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  build: {
    outDir: "dist",
    assetsDir: "assets",
    target: "es2022",
    sourcemap: false,
  },
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] },
  },
  test: {
    include: ["src/**/*.test.{ts,tsx}", "scripts/**/*.test.mjs"],
  },
});
