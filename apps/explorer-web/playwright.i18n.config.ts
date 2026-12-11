import { defineConfig, devices } from "@playwright/test";

// The language smoke of the explorer: the built app (vite preview) with its API answered from fixtures
// (e2e-i18n/fixtures.ts), so it needs no node. The real-chain suite is playwright.config.ts.
export default defineConfig({
  testDir: "e2e-i18n",
  workers: 1,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  webServer: { command: "pnpm exec vite preview --host 127.0.0.1 --port 4173 --strictPort", port: 4173, reuseExistingServer: false },
  use: { serviceWorkers: "block", baseURL: "http://127.0.0.1:4173", ...devices["Desktop Chrome"] },
});
