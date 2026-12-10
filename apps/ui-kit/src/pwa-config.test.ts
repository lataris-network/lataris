// The installable apps, checked against the files they ship: one manifest per app with every field an
// install sheet needs, the icons and screenshots it names present at their sizes in the app's public/,
// the same browser colours in every page's head and in the manifest (the header rail's steel), the
// service worker keeping the shell only (never the API, never /api/events), the website's pages
// network-first with the designed offline page, and export.sh copying exactly the icons the table names.
import { existsSync, readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ICON_FILES,
  MANIFEST_ICONS,
  manifestFor,
  PWA_APPS,
  PWA_COLORS,
  type PwaAppId,
  pwaPluginOptions,
  SCREENSHOT_FILES,
  SITE_CACHES,
} from "./pwa-config";

const APPS = new URL("../../", import.meta.url);
const appFile = (dir: string, file: string) => new URL(`${dir}/${file}`, APPS);
const IDS = Object.keys(PWA_APPS) as PwaAppId[];
const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** Width and height of a PNG, from its IHDR chunk. */
function pngSize(bytes: Uint8Array): [number, number] {
  const sig = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
  expect([...bytes.slice(0, 8)]).toEqual(sig);
  const v = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return [v.getUint32(16), v.getUint32(20)];
}

/** The value a primitive token is declared with in styles.css. */
function token(name: string): string {
  const m = new RegExp(`--${name}:\\s*(#[0-9a-f]{6})`).exec(css);
  if (!m?.[1]) throw new Error(`--${name} is not in styles.css`);
  return m[1];
}

type Route = { urlPattern: (o: { url: URL; sameOrigin: boolean; request: { mode: string } }) => boolean; handler: string; options?: Record<string, unknown> };

describe("the browser's colours", () => {
  it("are the header rail's plate (title and status bar) and the wall (splash), from the kit's tokens", () => {
    expect(PWA_COLORS.theme).toBe(token("steel-150"));
    expect(PWA_COLORS.themeDark).toBe(token("black-850"));
    expect(PWA_COLORS.background).toBe(token("steel-200"));
  });

  it.each(IDS)("%s: the page's head carries both theme colours, the touch icon and the home-screen title", (id) => {
    const app = PWA_APPS[id];
    const html = readFileSync(appFile(app.dir, "index.html"), "utf8");
    expect(html).toContain(`<meta name="theme-color" content="${PWA_COLORS.theme}" media="(prefers-color-scheme: light)" />`);
    expect(html).toContain(`<meta name="theme-color" content="${PWA_COLORS.themeDark}" media="(prefers-color-scheme: dark)" />`);
    expect(html.match(/name="theme-color"/g)).toHaveLength(2);
    expect(html).toContain('<link rel="apple-touch-icon" href="/apple-touch-icon.png" />');
    expect(html).toContain('<meta name="mobile-web-app-capable" content="yes" />');
    expect(html).toContain('<meta name="apple-mobile-web-app-capable" content="yes" />');
    expect(html).toContain('<meta name="apple-mobile-web-app-status-bar-style" content="default" />');
    expect(html).toContain(`<meta name="apple-mobile-web-app-title" content="${app.short_name}" />`);
    // The page's own title is the manifest's name (the website's pages each carry "<page> · Lataris").
    if (id !== "website") expect(html).toContain(`<title>${app.name}</title>`);
  });
});

describe("the manifests", () => {
  it("name each app once, all as Lataris", () => {
    const names = IDS.map((id) => PWA_APPS[id].name);
    expect(new Set(names).size).toBe(names.length);
    for (const n of names) expect(n).toMatch(/^Lataris\b/);
    expect(PWA_APPS.explorer.name).toBe("Lataris Explorer");
    expect(PWA_APPS.pos.name).toBe("Lataris Point of Sale");
    expect(PWA_APPS.wallet.name).toBe("Lataris Wallet");
  });

  it.each(IDS)("%s: every field an install sheet needs", (id) => {
    const m = manifestFor(id);
    expect(m.id).toBe("/");
    expect(m.start_url).toBe("/");
    expect(m.scope).toBe("/");
    expect(m.display).toBe("standalone");
    expect(m.name.length).toBeGreaterThan(0);
    // A launcher shows about twelve characters under an icon.
    expect(m.short_name.length).toBeLessThanOrEqual(13);
    expect(m.description.length).toBeGreaterThan(20);
    expect(m.lang).toBe("en");
    expect(m.theme_color).toBe(PWA_COLORS.theme);
    expect(m.background_color).toBe(PWA_COLORS.background);
    const icon = (size: number, purpose: string) => m.icons.find((i) => i.sizes === `${size}x${size}` && i.purpose === purpose);
    for (const [size, purpose] of [[192, "any"], [512, "any"], [192, "maskable"], [512, "maskable"], [512, "monochrome"]] as const) {
      expect(icon(size, purpose), `${size} ${purpose}`).toBeDefined();
    }
    // Relative to the manifest, so a site under a base path finds them.
    for (const i of m.icons) expect(i.src).not.toMatch(/^\//);
  });

  it("follow the site's base path", () => {
    const m = manifestFor("website", "/site/");
    expect([m.id, m.start_url, m.scope]).toEqual(["/site/", "/site/", "/site/"]);
  });

  it("let only the point of sale turn with its tablet", () => {
    expect(manifestFor("pos").orientation).toBe("any");
    for (const id of IDS.filter((i) => i !== "pos")) expect(manifestFor(id).orientation).toBeUndefined();
  });

  it.each(IDS)("%s: the icons are in public/ at their sizes", (id) => {
    const dir = PWA_APPS[id].dir;
    for (const file of ICON_FILES) {
      expect(existsSync(appFile(dir, `public/${file}`)), `${dir}/public/${file}`).toBe(true);
    }
    for (const i of MANIFEST_ICONS) {
      const [w, h] = pngSize(readFileSync(appFile(dir, `public/${i.src}`)));
      expect(`${w}x${h}`, i.src).toBe(i.sizes);
    }
    expect(pngSize(readFileSync(appFile(dir, "public/apple-touch-icon.png")))).toEqual([180, 180]);
  });

  it.each(IDS.filter((id) => PWA_APPS[id].screenshots))("%s: a wide and a narrow screenshot, at their sizes", (id) => {
    const m = manifestFor(id);
    expect(m.screenshots.map((s) => s.form_factor)).toEqual(["wide", "narrow"]);
    for (const s of Object.values(SCREENSHOT_FILES)) {
      const [w, h] = pngSize(readFileSync(appFile(PWA_APPS[id].dir, `public/${s.src}`)));
      expect([w, h], s.src).toEqual([s.width, s.height]);
      const entry = m.screenshots.find((x) => x.src === s.src);
      expect(entry?.sizes).toBe(`${s.width}x${s.height}`);
      expect(entry?.label.length).toBeGreaterThan(10);
    }
  });

  it("are the icons brand/tools/export.sh renders and copies into each app, in the app's own tile tone", () => {
    const sh = readFileSync(new URL("../../../brand/tools/export.sh", import.meta.url), "utf8");
    const list = (name: string) => (new RegExp(`${name}="([^"]+)"`).exec(sh)?.[1] ?? "").split(" ");
    expect(list("PWA_ICON_FILES").sort()).toEqual([...ICON_FILES].sort());
    const tones = Object.fromEntries(list("PWA_APP_TONES").map((p) => p.split(":")));
    expect(Object.keys(tones).sort()).toEqual(IDS.map((id) => PWA_APPS[id].dir).sort());
    // One tile tone per app: the explorer's light steel, the point of sale's
    // tile with the key tag, the brand's ink tile for the wallet, the website and the faucet.
    expect(tones).toEqual({ "explorer-web": "explorer", pos: "pos", "wallet-web": "brand", website: "brand", "faucet-web": "brand" });
    expect(list("PWA_TONES").sort()).toEqual([...new Set(Object.values(tones))].sort());
    // make_marks.py gives each app the favicon of the same tone.
    const py = readFileSync(new URL("../../../brand/tools/make_marks.py", import.meta.url), "utf8");
    const line = /^APP_TONE = \{(.*)\}$/m.exec(py)?.[1] ?? "";
    expect(Object.fromEntries([...line.matchAll(/"([^"]+)": "([^"]+)"/g)].map((m) => [m[1], m[2]]))).toEqual(tones);
  });

  it.each(IDS)("%s: the favicon is the app's own tile", (id) => {
    const dir = PWA_APPS[id].dir;
    const sh = readFileSync(new URL("../../../brand/tools/export.sh", import.meta.url), "utf8");
    const tone = new RegExp(`${dir}:(\\w+)`).exec(sh)?.[1];
    const brand = readFileSync(new URL(`../../../brand/logo/favicon-${tone}.svg`, import.meta.url), "utf8");
    expect(readFileSync(appFile(dir, "public/favicon.svg"), "utf8")).toBe(brand);
  });
});

describe("the service workers", () => {
  afterEach(() => vi.unstubAllGlobals());
  const url = (p: string) => new URL(p, "https://explorer.example");
  const routeFor = (routes: Route[], path: string, sameOrigin = true, mode = "cors") =>
    routes.find((r) => r.urlPattern({ url: url(path), sameOrigin, request: { mode } }));

  it.each(["explorer", "pos", "wallet"] as const)("%s: keeps the shell only, and asks the network for every API call", (id) => {
    const o = pwaPluginOptions(id);
    expect(o.injectRegister).toBe(false);
    expect(o.registerType).toBe("prompt");
    expect(o.filename).toBe("sw.js");
    expect(o.includeManifestIcons).toBe(false);
    expect(o.manifest).toEqual(manifestFor(id));
    const w = o.workbox as unknown as { globPatterns: string[]; navigateFallback: string; navigateFallbackDenylist: RegExp[]; runtimeCaching: Route[]; skipWaiting: boolean };
    // Scripts, styles, fonts, the page and the favicon; never the screenshots or icons.
    expect(w.globPatterns.join(" ")).not.toMatch(/png|webp|jpe?g/);
    expect(w.skipWaiting).toBe(false);
    expect(w.navigateFallback).toBe("/index.html");
    const denied = (p: string) => w.navigateFallbackDenylist.some((re) => re.test(p));
    expect(["/api", "/api/", "/api/summary", "/api/events"].every(denied)).toBe(true);
    expect(["/", "/blocks", "/apiary", "/send"].some(denied)).toBe(false);
    // Every API call goes to the network (never a cache); the live feed is not routed at all.
    expect(routeFor(w.runtimeCaching, "/api/summary")?.handler).toBe("NetworkOnly");
    expect(routeFor(w.runtimeCaching, "/api/session")?.handler).toBe("NetworkOnly");
    expect(routeFor(w.runtimeCaching, "/api/events")).toBeUndefined();
    expect(routeFor(w.runtimeCaching, "/api/summary", false)).toBeUndefined();
    expect(routeFor(w.runtimeCaching, "/assets/index.js")).toBeUndefined();
    expect(w.runtimeCaching.every((r) => r.handler === "NetworkOnly")).toBe(true);
  });

  it("website: pages network-first with the offline page; plates and fonts kept as used; no page fallback", () => {
    // The worker's own scope, as the start page's route reads it inside sw.js.
    vi.stubGlobal("self", { registration: { scope: "https://explorer.example/" } });
    const o = pwaPluginOptions("website");
    expect(o.injectRegister).toBe(false);
    expect(o.registerType).toBe("autoUpdate");
    const w = o.workbox as unknown as {
      globPatterns: string[];
      directoryIndex: null;
      navigateFallback: null;
      importScripts: string[];
      runtimeCaching: Route[];
    };
    expect(w.navigateFallback).toBeNull();
    // Precached: the start page, the offline page and the scripts and styles; no other page, no plate, no
    // font. The precached start page never answers "/" by itself (no directory index).
    expect(w.globPatterns).toContain("offline.html");
    expect(w.globPatterns).toContain("index.html");
    expect(w.directoryIndex).toBeNull();
    expect(w.globPatterns.join(" ")).not.toMatch(/\*\*\/\*\.html|woff2|webp|png/);
    // The start page: network-first, then the kept copy, then the precached one; never counted out.
    const home = routeFor(w.runtimeCaching, "/", true, "navigate");
    expect(home?.handler).toBe("NetworkFirst");
    expect(home?.options?.cacheName).toBe(SITE_CACHES.pages);
    expect(home?.options?.precacheFallback).toEqual({ fallbackURL: "/index.html" });
    expect(home?.options?.expiration).toBeUndefined();
    const page = routeFor(w.runtimeCaching, "/why", true, "navigate");
    expect(page).not.toBe(home);
    expect(page?.handler).toBe("NetworkFirst");
    expect(page?.options?.cacheName).toBe(SITE_CACHES.pages);
    expect(page?.options?.precacheFallback).toEqual({ fallbackURL: "/offline.html" });
    expect(page?.options?.cacheableResponse).toEqual({ statuses: [200] });
    expect(routeFor(w.runtimeCaching, "/assets/doors-upper-abc.webp")?.handler).toBe("StaleWhileRevalidate");
    expect(routeFor(w.runtimeCaching, "/assets/doors-upper-abc.webp")?.options?.cacheName).toBe(SITE_CACHES.plates);
    expect(routeFor(w.runtimeCaching, "/assets/Archivo-var.woff2")?.options?.cacheName).toBe(SITE_CACHES.fonts);
    // status.json and other data are never routed (always the network).
    expect(routeFor(w.runtimeCaching, "/status.json")).toBeUndefined();
    expect(routeFor(w.runtimeCaching, "/assets/main.js")).toBeUndefined();
    // Under a base path the fallbacks follow it, and the start page is the scope's own address.
    vi.stubGlobal("self", { registration: { scope: "https://explorer.example/site/" } });
    const based = pwaPluginOptions("website", "/site/").workbox as unknown as { runtimeCaching: Route[] };
    expect(routeFor(based.runtimeCaching, "/site/why", true, "navigate")?.options?.precacheFallback).toEqual({ fallbackURL: "/site/offline.html" });
    expect(routeFor(based.runtimeCaching, "/site/", true, "navigate")?.options?.precacheFallback).toEqual({ fallbackURL: "/site/index.html" });
    expect(routeFor(based.runtimeCaching, "/", true, "navigate")?.options?.precacheFallback).toEqual({ fallbackURL: "/site/offline.html" });
    vi.unstubAllGlobals();
  });

  describe("website: a new worker fetches the kept pages again (public/sw-pages.js)", () => {
    const js = readFileSync(appFile("website", "public/sw-pages.js"), "utf8");
    type Answer = { status: number; redirected?: boolean; body?: string } | "offline";

    /** Runs the script in a stand-in worker (its caches, fetch and activate event); returns the kept
     * pages afterwards and what was fetched. */
    async function activate(kept: Record<string, string>, answer: (url: string) => Answer) {
      const pages = new Map(Object.entries(kept));
      const fetched: { url: string; cache: string | undefined }[] = [];
      const cache = {
        keys: async () => [...pages.keys()].map((url) => ({ url })),
        put: async (req: { url: string }, res: { text(): Promise<string> }) => void pages.set(req.url, await res.text()),
        delete: async (req: { url: string }) => pages.delete(req.url),
      };
      const caches = { has: async (n: string) => n === SITE_CACHES.pages, open: async () => cache };
      const fetchStub = async (url: string, init: { cache?: string }) => {
        fetched.push({ url, cache: init.cache });
        const a = answer(url);
        if (a === "offline") throw new TypeError("Failed to fetch");
        return { status: a.status, redirected: a.redirected === true, text: async () => a.body ?? "" };
      };
      const listeners = new Map<string, (e: unknown) => void>();
      const self = { addEventListener: (type: string, fn: (e: unknown) => void) => listeners.set(type, fn) };
      new Function("self", "caches", "fetch", js)(self, caches, fetchStub);
      let done: Promise<unknown> = Promise.resolve();
      listeners.get("activate")?.({ waitUntil: (p: Promise<unknown>) => void (done = p) });
      await done;
      return { pages: Object.fromEntries(pages), fetched };
    }

    it("is loaded by the website's worker, which also precaches the offline page it needs", () => {
      expect((pwaPluginOptions("website").workbox as unknown as { importScripts: string[] }).importScripts).toEqual(["sw-pages.js"]);
      expect(js).not.toContain("caches.delete(");
      expect(existsSync(appFile("website", "offline.html"))).toBe(true);
    });

    it("keeps every page it can fetch, now as the new build serves it, past the browser's HTTP cache", async () => {
      const r = await activate({ "https://x/": "old home", "https://x/why": "old why" }, (url) => ({ status: 200, body: `new ${url}` }));
      expect(r.pages).toEqual({ "https://x/": "new https://x/", "https://x/why": "new https://x/why" });
      expect(r.fetched.every((f) => f.cache === "no-cache")).toBe(true);
    });

    it("lets go a page it cannot fetch then (it names files no longer kept), and never keeps an error or a redirect", async () => {
      const r = await activate(
        { "https://x/why": "old", "https://x/faq": "old", "https://x/gone": "old", "https://x/moved": "old" },
        (url) =>
          url.endsWith("/faq") ? "offline" : url.endsWith("/gone") ? { status: 404 } : url.endsWith("/moved") ? { status: 200, redirected: true } : { status: 200, body: "new" },
      );
      expect(r.pages).toEqual({ "https://x/why": "new" });
    });
  });

  it("faucet: a manifest and icons, no worker", () => {
    expect(PWA_APPS.faucet.worker).toBe("none");
    expect(() => pwaPluginOptions("faucet")).toThrow(/no service worker/);
    const config = readFileSync(appFile("faucet-web", "vite.config.ts"), "utf8");
    expect(config).toContain('manifestFor("faucet")');
    expect(config).not.toMatch(/VitePWA|vite-plugin-pwa/);
  });
});
