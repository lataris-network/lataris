import { defineConfig, devices } from "@playwright/test";

// A real payment on a running devnet (devnet/up.sh), driven by `devnet/devnet.py check`, which
// passes everything through LTR_DEVNET_* variables. Not part of `pnpm e2e`.
export default defineConfig({
  testDir: "e2e-devnet",
  workers: 1,
  retries: 0,
  timeout: 300_000,
  expect: { timeout: 60_000 },
  reporter: [["list"]],
  use: { ...devices["Desktop Chrome"], trace: "retain-on-failure" },
});
