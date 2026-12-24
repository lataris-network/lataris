import { defineConfig, devices } from "@playwright/test";

// The pay page in the lead's browsers: the built files served by e2e/stub-server.mjs under the listener's own
// headers, with its API answered from fixtures (a state per page token; POST /__set changes one). The "real"
// project opens signed links on a real ltr-walletd instead (e2e/real.spec.ts).
export default defineConfig({
  testDir: "e2e",
  workers: 1,
  retries: 0,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  reporter: [["list"]],
  webServer: { command: "node e2e/stub-server.mjs", port: 4175, reuseExistingServer: false },
  use: { serviceWorkers: "block", baseURL: "http://127.0.0.1:4175" },
  projects: [
    { name: "desktop", testMatch: /pay\.spec\.ts/, use: { ...devices["Desktop Chrome"] } },
    { name: "phone", testMatch: /pay\.spec\.ts/, use: { ...devices["Pixel 7"] } },
    { name: "dark", testMatch: /pay\.spec\.ts/, use: { ...devices["Desktop Chrome"], colorScheme: "dark" } },
    { name: "phone-dark", testMatch: /pay\.spec\.ts/, use: { ...devices["Pixel 7"], colorScheme: "dark" } },
    { name: "real", testMatch: /real\.spec\.ts/, use: { ...devices["Desktop Chrome"] } },
  ],
});
