import { defineConfig, devices } from "@playwright/test";

// The faucet in every language: the built page (vite preview) with its API answered from fixtures.
export default defineConfig({
  testDir: "e2e",
  workers: 1,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  webServer: { command: "pnpm exec vite preview --host 127.0.0.1 --port 4174 --strictPort", port: 4174, reuseExistingServer: false },
  use: { serviceWorkers: "block", baseURL: "http://127.0.0.1:4174", ...devices["Desktop Chrome"] },
});
