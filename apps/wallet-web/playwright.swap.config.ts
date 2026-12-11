import { defineConfig, devices } from "@playwright/test";
import { execFileSync } from "node:child_process";

// The swap screens against a wallet service that is only a mock: the Vite dev server serves the app and
// e2e-swap/swap.spec.ts answers /api with page.route. No node, no wallet service, no Bitcoin.
//
// A free port, chosen once by the main process: the workers read the same configuration again and inherit
// the variable, so every process agrees on it.
process.env.SWAPUI_PORT ??= execFileSync(process.execPath, [
  "-e",
  "const s=require('net').createServer();s.listen(0,'127.0.0.1',()=>{process.stdout.write(String(s.address().port));s.close()})",
])
  .toString()
  .trim();
const port = Number(process.env.SWAPUI_PORT);
const baseURL = `http://127.0.0.1:${port}`;

const desktop = { ...devices["Desktop Chrome"], viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 };
const phone = { ...devices["Desktop Chrome"], viewport: { width: 390, height: 844 }, deviceScaleFactor: 1, isMobile: true, hasTouch: true };

export default defineConfig({
  testDir: "e2e-swap",
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: [["list"]],
  use: { baseURL, trace: "retain-on-failure", serviceWorkers: "block" },
  webServer: {
    command: `pnpm exec vite --host 127.0.0.1 --port ${port} --strictPort`,
    url: baseURL,
    reuseExistingServer: false,
    timeout: 120_000,
  },
  // The behaviour once, at desktop size; then every screen at 1440 × 900 and 390 × 844, light and dark.
  projects: [
    { name: "flows", grep: /@flow/, use: desktop },
    { name: "desktop-light", grep: /@view/, use: { ...desktop, colorScheme: "light" } },
    { name: "desktop-dark", grep: /@view/, use: { ...desktop, colorScheme: "dark" } },
    { name: "phone-light", grep: /@view/, use: { ...phone, colorScheme: "light" } },
    { name: "phone-dark", grep: /@view/, use: { ...phone, colorScheme: "dark" } },
  ],
});
