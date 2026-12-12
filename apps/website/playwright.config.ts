import { defineConfig, devices } from "@playwright/test";

// The built site (dist/) on a plain static file server started by e2e/setup.ts.
//
// Chromium by default (check.yml). LTR_E2E_ENGINE=firefox or webkit runs the same projects on that engine
// (.github/workflows/rehearsal.yml, "browsers"; it needs `playwright install --with-deps firefox webkit`).
// Two things do not run on every engine, and each is left out below with its reason.
const engine = process.env.LTR_E2E_ENGINE || "chromium";
if (engine !== "chromium" && engine !== "firefox" && engine !== "webkit") {
  throw new Error(`LTR_E2E_ENGINE is chromium, firefox or webkit, not "${engine}"`);
}
const desktop = { chromium: devices["Desktop Chrome"], firefox: devices["Desktop Firefox"], webkit: devices["Desktop Safari"] }[engine];
// Playwright's Firefox has no mobile emulation (isMobile), which the phone project's checks branch on.
const phone = { chromium: devices["Pixel 7"], webkit: devices["iPhone 15"] }[engine as "chromium" | "webkit"];

export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/setup.ts",
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: [["list"]],
  outputDir: engine === "chromium" ? "test-results" : `test-results/${engine}`,
  // pwa.spec.ts is the install check of Chromium itself (a persistent Chromium profile, CDP's installability
  // errors, beforeinstallprompt): it launches Chromium whatever the project says.
  testIgnore: engine === "chromium" ? [] : [/pwa\.spec\.ts/],
  use: { trace: "retain-on-failure" },
  projects: [
    { name: "desktop", use: { ...desktop } },
    ...(phone ? [{ name: "phone", use: { ...phone } }] : []),
    { name: "dark", use: { ...desktop, colorScheme: "dark" as const } },
  ],
});
