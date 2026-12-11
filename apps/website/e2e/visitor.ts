// A visitor's system for a test: what the browser says about itself, set before the page's own scripts run, so
// the Download page's detection sees the same on every project (desktop, phone, dark).
import type { Page } from "@playwright/test";

export interface Visitor {
  name: string;
  userAgent: string;
  platform: string;
  mobile: boolean;
  touchPoints: number;
}

const CHROME = "AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

export const VISITORS = {
  windows: { name: "windows", userAgent: `Mozilla/5.0 (Windows NT 10.0; Win64; x64) ${CHROME}`, platform: "Win32", mobile: false, touchPoints: 0 },
  mac: { name: "mac", userAgent: `Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) ${CHROME}`, platform: "MacIntel", mobile: false, touchPoints: 0 },
  linux: { name: "linux", userAgent: `Mozilla/5.0 (X11; Linux x86_64) ${CHROME}`, platform: "Linux x86_64", mobile: false, touchPoints: 0 },
  android: {
    name: "phone",
    userAgent: `Mozilla/5.0 (Linux; Android 14; Pixel 7) ${CHROME.replace("Safari", "Mobile Safari")}`,
    platform: "Linux armv8l",
    mobile: true,
    touchPoints: 5,
  },
  chromeos: { name: "chromeos", userAgent: `Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) ${CHROME}`, platform: "Linux x86_64", mobile: false, touchPoints: 0 },
} as const satisfies Record<string, Visitor>;

/** Makes the page's browser say it is `v`'s. Call before `page.goto`. */
export async function visitAs(page: Page, v: Visitor): Promise<void> {
  await page.addInitScript((visitor) => {
    const define = (name: string, value: unknown) => Object.defineProperty(navigator, name, { get: () => value, configurable: true });
    define("userAgent", visitor.userAgent);
    define("platform", visitor.platform);
    define("maxTouchPoints", visitor.touchPoints);
    define("userAgentData", undefined);
  }, v);
}
