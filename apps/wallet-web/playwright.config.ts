import { defineConfig, devices } from "@playwright/test";

// One regtest chain and three wallet services (e2e/setup.ts). The flows run in order on the
// desktop project; the phone and dark projects then visit every page of the resulting wallet.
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
    // The everyday features (send everything, several recipients, cancel, search, theme, …), on a wallet
    // service of their own, after the flows.
    { name: "everyday", testMatch: /everyday\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Desktop Chrome"] } },
    // The wallet in every language (e2e/languages.spec.ts), on the first wallet service; at phone size too.
    { name: "languages", testMatch: /languages\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Desktop Chrome"] } },
    { name: "languages-phone", testMatch: /languages\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Pixel 7"] } },
    // The installable app (manifest, service worker, offline, installability): once, after the flows.
    { name: "pwa", testMatch: /pwa\.spec\.ts/, dependencies: ["desktop"], use: { ...devices["Desktop Chrome"] } },
  ],
});
