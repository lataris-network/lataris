import { defineConfig, devices } from "@playwright/test";

// The browser wallet (VITE_WALLET_BACKEND=browser, dist-browser/) against a regtest chain, the explorer's
// wallet service and wallet.caddy's headers (e2e-browser/setup.ts). The flows and the leak checks run in
// order on the desktop project; the views then visit every screen at 390 and 1440 px, light and dark (one
// project: the spec sets each viewport and colour scheme itself).
//
//   scripts/heavy.sh bash -c 'cd apps/wallet-web \
//     && LTR_WALLET_TEST_CORE=1 LTR_WALLET_WASM_DIR=../../target/wallet-wasm-test/pkg VITE_WALLET_BACKEND=browser pnpm build \
//     && pnpm exec playwright test -c playwright.browser.config.ts'
// The regtest core (scripts/build-wallet-wasm.sh --test-net) and the binaries (cargo build -p latarisd
// -p ltr-walletd -p ltr-explorer) come first. Chromium only: Firefox and WebKit are not installed here.
export default defineConfig({
  testDir: "e2e-browser",
  globalSetup: "./e2e-browser/setup.ts",
  globalTeardown: "./e2e-browser/teardown.ts",
  workers: 1,
  fullyParallel: false,
  retries: 0,
  // The key derivation and the scans take seconds in a browser.
  timeout: 240_000,
  expect: { timeout: 30_000 },
  reporter: [["list"]],
  use: { trace: "retain-on-failure" },
  projects: [
    { name: "flows", testMatch: /(flows|security|sheets)\.spec\.ts/, use: { ...devices["Desktop Chrome"] } },
    { name: "views", testMatch: /views\.spec\.ts/, dependencies: ["flows"], use: { ...devices["Desktop Chrome"] } },
    // The browser wallet in every language and its language offer (e2e-browser/languages.spec.ts).
    { name: "languages", testMatch: /languages\.spec\.ts/, dependencies: ["flows"], use: { ...devices["Desktop Chrome"] } },
    // The install path on a phone: the iPhone plate, the installed app, the install dock (e2e-browser/install.spec.ts).
    { name: "install", testMatch: /install\.spec\.ts/, dependencies: ["flows"], use: { ...devices["Desktop Chrome"] } },
    // The release check against a site that gives the browser another worker than it shows the check (e2e-browser/release.spec.ts).
    { name: "release", testMatch: /release\.spec\.ts/, use: { ...devices["Desktop Chrome"] } },
  ],
});
