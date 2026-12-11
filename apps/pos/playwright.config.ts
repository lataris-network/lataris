import { defineConfig, devices } from "@playwright/test";

// One regtest chain, the shop's and a customer's wallet services, and two POS servers (e2e/setup.ts).
// The flows run in order on the desktop project; the phone and dark projects then check the screens.
export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/setup.ts",
  globalTeardown: "./e2e/teardown.ts",
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 90_000,
  expect: { timeout: 20_000 },
  reporter: [["list"]],
  use: { trace: "retain-on-failure" },
  projects: [
    { name: "desktop", testMatch: /flows\.spec\.ts/, use: { ...devices["Desktop Chrome"] } },
    { name: "phone", testMatch: /views\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Pixel 7"] } },
    {
      name: "dark",
      testMatch: /views\.spec\.ts/,
      dependencies: ["desktop"],
      use: { ...devices["Desktop Chrome"], colorScheme: "dark" },
    },
    // English, Arabic and Japanese at 390 px, and the language menu.
    { name: "languages", testMatch: /languages\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Desktop Chrome"] } },
    // The installable app (manifest, service worker, offline, installability): once, after the flows.
    { name: "pwa", testMatch: /pwa\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Desktop Chrome"] } },
  ],
});
