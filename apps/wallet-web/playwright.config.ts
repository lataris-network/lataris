import { defineConfig, devices } from "@playwright/test";

// One regtest chain and three wallet services (e2e/setup.ts). The flows run in order on the
// desktop project; the phone and dark projects then visit every page of the resulting wallet.
//
// Chromium by default (check.yml). LTR_E2E_ENGINE=firefox or webkit runs the same flows on that engine, one
// engine per run, each with a chain of its own (.github/workflows/rehearsal.yml, "browsers"; it needs
// `playwright install --with-deps firefox webkit`). Two things do not run on every engine, and each is left
// out below with its reason.
const engine = process.env.LTR_E2E_ENGINE || "chromium";
if (engine !== "chromium" && engine !== "firefox" && engine !== "webkit") {
  throw new Error(`LTR_E2E_ENGINE is chromium, firefox or webkit, not "${engine}"`);
}
const desktop = { chromium: devices["Desktop Chrome"], firefox: devices["Desktop Firefox"], webkit: devices["Desktop Safari"] }[engine];
// On Firefox and WebKit (the rehearsal) a failed test is tried again, twice at most, and Playwright reports a test
// that then passes as flaky; the first retry is traced. On Chromium (check.yml) nothing is retried, as before.
const otherEngine = engine !== "chromium";
// Playwright's Firefox has no mobile emulation (isMobile): the phone projects run on Chromium and WebKit only.
const phone = { chromium: devices["Pixel 7"], webkit: devices["iPhone 15"] }[engine as "chromium" | "webkit"];

export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/setup.ts",
  globalTeardown: "./e2e/teardown.ts",
  workers: 1,
  fullyParallel: false,
  retries: otherEngine ? 2 : 0,
  timeout: 90_000,
  expect: { timeout: 20_000 },
  reporter: [["list"]],
  outputDir: engine === "chromium" ? "test-results" : `test-results/${engine}`,
  use: { trace: otherEngine ? "on-first-retry" : "retain-on-failure" },
  projects: [
    { name: "desktop", testMatch: /flows\.spec\.ts/, use: { ...desktop } },
    ...(phone ? [{ name: "phone", testMatch: /views\.spec\.ts/, dependencies: ["desktop"], use: { ...phone } }] : []),
    {
      name: "dark",
      testMatch: /views\.spec\.ts/,
      dependencies: ["desktop"],
      use: { ...desktop, colorScheme: "dark" as const },
    },
    // The everyday features (send everything, several recipients, cancel, search, theme, …), on a wallet
    // service of their own, after the flows.
    { name: "everyday", testMatch: /everyday\.spec\.ts/, dependencies: ["desktop"], use: { ...desktop } },
    // A shared wallet (2 of 3): three wallet services make it from their own pages and pay from it (e2e/shared.spec.ts).
    { name: "shared", testMatch: /shared\.spec\.ts/, dependencies: ["desktop"], use: { ...desktop } },
    // The wallet in every language (e2e/languages.spec.ts), on the first wallet service; at phone size too.
    { name: "languages", testMatch: /languages\.spec\.ts/, dependencies: ["desktop"], use: { ...desktop } },
    ...(phone ? [{ name: "languages-phone", testMatch: /languages\.spec\.ts/, dependencies: ["desktop"], use: { ...phone } }] : []),
    // The installable app (manifest, service worker, offline, installability): once, after the flows. It is the
    // install check of Chromium itself (a persistent Chromium profile, CDP's installability errors,
    // beforeinstallprompt) and launches Chromium whatever the project says, so it runs on Chromium only.
    ...(engine === "chromium"
      ? [{ name: "pwa", testMatch: /pwa\.spec\.ts/, dependencies: ["desktop"], use: { ...desktop } }]
      : []),
  ],
});
