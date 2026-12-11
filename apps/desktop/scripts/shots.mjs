#!/usr/bin/env node
// Screenshots of the desktop screens in the languages given (default: en ar ja), from the real React app in a
// browser: Vite serves the app, Playwright's Chromium opens it with a stand-in for Tauri's bridge that answers
// the app's commands from src/fixtures.ts. Output: --out DIR (default test-results/shots), one PNG per screen
// and language, plus a check that the page's lang/dir are right and nothing is wider than the window.
//
//   scripts/heavy.sh node apps/desktop/scripts/shots.mjs [--out DIR] [en ar ja …]
import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const app = path.resolve(here, "..");
const repo = path.resolve(app, "../..");
const args = process.argv.slice(2);
const oi = args.indexOf("--out");
const out = path.resolve(oi >= 0 ? (args.splice(oi, 2)[1] ?? "") : path.join(app, "test-results/shots"));
const locales = args.length ? args : ["en", "ar", "ja"];
mkdirSync(out, { recursive: true });

const fx = await import(pathToFileURL(path.join(app, "src/fixtures.ts")).href);
const { chromium } = createRequire(path.join(repo, "apps/wallet-web/package.json"))("@playwright/test");

const PORT = 1431;
const vite = spawn(path.join(app, "node_modules/.bin/vite"), ["--port", String(PORT), "--strictPort"], { cwd: app, stdio: "ignore" });
const stop = () => vite.kill("SIGTERM");
process.on("exit", stop);
for (let i = 0; ; i++) {
  try {
    if ((await fetch(`http://127.0.0.1:${PORT}/`)).ok) break;
  } catch {}
  if (i > 100) throw new Error("vite did not start");
  await new Promise((r) => setTimeout(r, 300));
}

const browser = await chromium.launch();
const problems = [];
try {
  for (const locale of locales) {
    const dir = locale === "ar" ? "rtl" : "ltr";
    const scenes = [
      ["first-run", fx.firstRun, null],
      ["dashboard", fx.base, null],
      ["settings", fx.base, "settings"],
      ["help-about", fx.base, "about"],
      ["cold-signer", fx.cold, "cold"],
      ["watch-only", fx.watchOnly, null],
      ["remote", fx.remote, null],
    ];
    for (const [name, status, action] of scenes) {
      const ctx = await browser.newContext({ locale, viewport: { width: 1180, height: 900 } });
      const page = await ctx.newPage();
      await page.addInitScript(
        ([data, loc]) => {
          localStorage.setItem("ltr-locale", loc);
          window.__TAURI_INTERNALS__ = {
            invoke: async (cmd) => {
              if (cmd === "status") return data.status;
              if (cmd === "logs") return [];
              if (cmd === "log_history") return data.logs;
              if (cmd === "cold_import") return data.imported;
              return null;
            },
            transformCallback: () => 0,
          };
        },
        [{ status, logs: fx.logLines, imported: fx.imported }, locale],
      );
      await page.goto(`http://127.0.0.1:${PORT}/`);
      await page.waitForSelector(".shell main > *");
      if (action === "settings") await page.locator(".topbar-end .button-secondary", { has: page.locator("svg") }).last().click();
      if (action === "about") {
        await page.locator(".help-menu summary").click();
        await page.locator(".help-list li:last-child button").click();
      }
      if (action === "cold") {
        await page.locator("#pslt-text").fill("cHNsdAA=");
        await page.locator(".step .actions button").last().click();
        await page.waitForSelector("#step-review");
      }
      await page.waitForTimeout(400);
      const state = await page.evaluate(() => ({
        lang: document.documentElement.lang,
        dir: document.documentElement.dir,
        wide: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      }));
      if (state.lang !== locale) problems.push(`${locale} ${name}: lang is ${state.lang}`);
      if (state.dir !== dir) problems.push(`${locale} ${name}: dir is ${state.dir}`);
      if (state.wide > 1) problems.push(`${locale} ${name}: ${state.wide}px wider than the window`);
      await page.screenshot({ path: path.join(out, `${locale}-${name}.png`), fullPage: true });
      await ctx.close();
    }
  }
} finally {
  await browser.close();
  stop();
}
if (problems.length) {
  console.error(problems.join("\n"));
  process.exit(1);
}
console.log(`screenshots in ${out}`);
