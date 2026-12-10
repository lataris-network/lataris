#!/usr/bin/env node
// The installable apps' screenshots for the browser's richer install sheet (pwa-config.ts: SCREENSHOT_FILES):
// one wide (1280 × 720) and one narrow (750 × 1334, a 375 × 667 phone at 2×) per app, taken from the real
// built app on a running service, written to the app's public/ folder (then rebuild the app).
//
//   node apps/ui-kit/scripts/pwa-screenshots.mjs --explorer http://127.0.0.1:47535 \
//     --pos http://127.0.0.1:47538 --wallet 'http://127.0.0.1:47534/#token=…' --website http://127.0.0.1:4173
//
// Give any of the four. The wallet's address is a sign-in link (`ltr-wallet-cli weburl`); the point of sale
// must answer without a token (loopback). Take them on the network the apps will serve (its network tag
// shows in the header), with real figures: nothing here makes any up. A render: run it through the lock,
//   HEAVY_LABEL=pwa-shots scripts/heavy.sh node apps/ui-kit/scripts/pwa-screenshots.mjs …
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const APPS = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
// Playwright from an app that already has it (the end-to-end tests' own).
const { chromium } = createRequire(path.join(APPS, "website", "package.json"))("@playwright/test");

const args = new Map();
for (let i = 2; i < process.argv.length; i += 2) args.set(process.argv[i].replace(/^--/, ""), process.argv[i + 1]);

/** Each app: its folder, and what to do once the page is open so the screen shows the app at work. */
const SHOTS = {
  explorer: { dir: "explorer-web", ready: (p) => p.getByRole("heading", { level: 1, name: "Overview" }).waitFor() },
  pos: {
    dir: "pos",
    ready: async (p) => {
      await p.getByRole("group", { name: "Amount keypad" }).waitFor();
      for (const k of "12.5") await p.keyboard.press(k);
      await p.getByRole("button", { name: /^Charge 12\.5/ }).waitFor();
      await p.mouse.move(0, 0);
    },
  },
  wallet: { dir: "wallet-web", ready: (p) => p.getByRole("heading", { level: 1, name: "Overview" }).waitFor({ timeout: 20_000 }) },
  website: { dir: "website", ready: (p) => p.getByRole("heading", { level: 1 }).first().waitFor() },
};

const browser = await chromium.launch();
try {
  for (const [name, shot] of Object.entries(SHOTS)) {
    const url = args.get(name);
    if (!url) continue;
    // A sign-in link works once: the second screenshot reuses the first one's session.
    let storageState;
    for (const [kind, viewport, scale] of [
      ["wide", { width: 1280, height: 720 }, 1],
      ["narrow", { width: 375, height: 667 }, 2],
    ]) {
      const context = await browser.newContext({ viewport, deviceScaleFactor: scale, colorScheme: "light", reducedMotion: "reduce", storageState });
      const page = await context.newPage();
      await page.goto(storageState ? url.replace(/#.*$/, "") : url);
      await shot.ready(page);
      await page.waitForLoadState("networkidle");
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(400);
      const file = path.join(APPS, shot.dir, "public", `screenshot-${kind}.png`);
      await page.screenshot({ path: file });
      console.log(`wrote ${path.relative(path.join(APPS, ".."), file)}`);
      storageState = await context.storageState();
      await context.close();
    }
  }
} finally {
  await browser.close();
}
