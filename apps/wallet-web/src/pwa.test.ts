// The web wallet's service worker never caches or answers anything under /api: the options vite.config.ts
// builds it from (src/pwa.ts), read as workbox reads them.
import { existsSync, readFileSync } from "node:fs";
import { matchesGlob } from "node:path";
import { describe, expect, it } from "vitest";
import { walletPwaOptions } from "./pwa";

interface Route {
  urlPattern: (o: { url: URL; sameOrigin: boolean; request: { mode: string } }) => boolean;
  handler: string;
  options?: { cacheName?: string };
}

const options = walletPwaOptions();
const w = options.workbox as unknown as {
  globPatterns: string[];
  globIgnores: string[];
  navigateFallback: string | null;
  navigateFallbackDenylist: RegExp[];
  runtimeCaching: Route[];
};
const ORIGIN = "http://127.0.0.1:47534";
const API = ["/api", "/api/", "/api/session", "/api/rpc", "/api/events", "/api/nothing", "/api/rpc.js", "/api/x/index.html"];
const PAGES = ["/", "/send", "/history", "/tx/ab", "/apiary", "/settings"];

describe("the web wallet's service worker", () => {
  it("is built by vite.config.ts from these options", () => {
    const config = readFileSync(new URL("../vite.config.ts", import.meta.url), "utf8");
    expect(config).toMatch(/import \{ walletPwaOptions \} from "\.\/src\/pwa(?:\.ts)?";/);
    expect(config).toMatch(/VitePWA\(walletPwaOptions\(\)\)/);
    expect(config).not.toMatch(/pwaPluginOptions/);
  });

  it("never answers a navigation under /api with the shell", () => {
    expect(w.navigateFallback).toBe("/index.html");
    const denied = (p: string) => w.navigateFallbackDenylist.some((re) => re.test(new URL(p, ORIGIN).pathname));
    expect(API.filter((p) => !denied(p))).toEqual([]);
    expect(PAGES.filter(denied)).toEqual([]);
  });

  it("sends every /api request to the network, and caches nothing at run time", () => {
    for (const p of API) {
      for (const mode of ["cors", "same-origin", "navigate", "no-cors"]) {
        for (const sameOrigin of [true, false]) {
          const routes = w.runtimeCaching.filter((r) => r.urlPattern({ url: new URL(p, ORIGIN), sameOrigin, request: { mode } }));
          expect(routes.map((r) => r.handler).filter((h) => h !== "NetworkOnly"), `${p} ${mode}`).toEqual([]);
        }
      }
    }
    expect(w.runtimeCaching.every((r) => r.handler === "NetworkOnly" && r.options?.cacheName === undefined)).toBe(true);
  });

  it("never precaches a file under api/, and the build has none", () => {
    const precached = (file: string) =>
      w.globPatterns.some((g) => matchesGlob(file, g)) && !w.globIgnores.some((g) => matchesGlob(file, g));
    expect(["index.html", "assets/index-abc.js", "assets/index-abc.css", "favicon.svg"].every(precached)).toBe(true);
    expect(["api/session.html", "api/rpc.js", "api/x/y.css", "api/font.woff2", "icon-192.png"].filter(precached)).toEqual([]);
    // public/ is copied into the build as it is.
    expect(existsSync(new URL("../public/api", import.meta.url))).toBe(false);
  });
});
