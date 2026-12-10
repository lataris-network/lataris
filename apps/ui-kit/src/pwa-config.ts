// The installable web apps' shared settings: one table of names, the manifest every app serves, and the
// service worker each one builds with vite-plugin-pwa. Plain data and functions only (no DOM, no Node):
// each app's vite.config.ts imports this file, and pwa-config.test.ts checks it against the apps' files.
//
// Icons: brand/tools/export.sh renders them from brand/logo (make_marks.py) and copies ICON_FILES into the
// public/ folder of every app in PWA_APPS, each app in its own tile tone (the wallet, website and faucet the
// brand's ink tile, the explorer the light steel tile, the point of sale the ink tile with the key tag). Screenshots: scripts/pwa-screenshots.mjs takes them from the
// built apps (wide 1280 × 720, narrow 750 × 1334) into the same folders.

/** The steel the browser draws around an app. The title bar and status bar continue the header rail
 * (plate steel, blackened plate in the dark scheme); the splash screen is the wall, the app's ground.
 * The same values as --steel-150, --black-850 and --steel-200 in styles.css (pwa-config.test.ts). */
export const PWA_COLORS = { theme: "#e3e5e7", themeDark: "#1f2226", background: "#d3d6d9" } as const;

export type PwaAppId = "explorer" | "pos" | "wallet" | "website" | "faucet";

export interface ManifestIcon {
  src: string;
  sizes: string;
  type: string;
  purpose: "any" | "maskable" | "monochrome";
}

export interface ManifestScreenshot {
  src: string;
  sizes: string;
  type: string;
  form_factor: "wide" | "narrow";
  label: string;
}

export interface WebAppManifest {
  id: string;
  name: string;
  short_name: string;
  description: string;
  lang: string;
  dir: "ltr";
  start_url: string;
  scope: string;
  display: "standalone";
  orientation?: "any";
  theme_color: string;
  background_color: string;
  categories: string[];
  icons: ManifestIcon[];
  screenshots: ManifestScreenshot[];
}

/** The manifest's icons, relative to the manifest (so a site under a base path finds them). The plain
 * icons are the app icon (the mark on the app's own tile, 62 % of it); the maskable ones draw the mark at
 * 56 % so a circle (Android's mask) never cuts it; the monochrome one is the mark alone, for themed icons,
 * the same for every app. */
export const MANIFEST_ICONS: readonly ManifestIcon[] = [
  { src: "icon-192.png", sizes: "192x192", type: "image/png", purpose: "any" },
  { src: "icon-512.png", sizes: "512x512", type: "image/png", purpose: "any" },
  { src: "icon-maskable-192.png", sizes: "192x192", type: "image/png", purpose: "maskable" },
  { src: "icon-maskable-512.png", sizes: "512x512", type: "image/png", purpose: "maskable" },
  { src: "icon-monochrome-512.png", sizes: "512x512", type: "image/png", purpose: "monochrome" },
];

/** The files every installable app keeps in public/: the manifest's icons and the Apple touch icon. */
export const ICON_FILES: readonly string[] = [...MANIFEST_ICONS.map((i) => i.src), "apple-touch-icon.png"];

/** The two screenshots of an app's richer install sheet, in its public/ folder. */
export const SCREENSHOT_FILES = {
  wide: { src: "screenshot-wide.png", width: 1280, height: 720 },
  narrow: { src: "screenshot-narrow.png", width: 750, height: 1334 },
} as const;

export interface PwaApp {
  /** The folder under apps/. */
  dir: string;
  name: string;
  short_name: string;
  description: string;
  /** What the two screenshots show, for the install sheet's alternative text. */
  screenshots: { wide: string; narrow: string } | null;
  categories: string[];
  /** The point of sale turns with its tablet; the others keep the browser's choice. */
  orientation?: "any";
  /** The service worker: an app's shell (explorer, point of sale, wallet), the website's pages, or none. */
  worker: "shell" | "site" | "none";
}

/** One name for one thing: each installable app as the launcher, the install sheet and the task switcher
 * name it, in the same form as each app's page titles ("Overview · Lataris Explorer") and the label after
 * the lockup in its header ("Explorer"). The wallet's name cannot carry its network (one build serves every
 * network): its page title does ("Send · Lataris Wallet · Testnet"). */
export const PWA_APPS: Readonly<Record<PwaAppId, PwaApp>> = {
  explorer: {
    dir: "explorer-web",
    name: "Lataris Explorer",
    short_name: "Explorer",
    description: "Look up Lataris blocks, transactions, addresses and the mempool.",
    screenshots: {
      wide: "The overview: the chain's height, supply and latest blocks.",
      narrow: "The overview on a phone.",
    },
    categories: ["finance", "utilities"],
    worker: "shell",
  },
  pos: {
    dir: "pos",
    name: "Lataris Point of Sale",
    short_name: "Point of Sale",
    description: "Ask for a payment in LTR with a QR code and watch it arrive.",
    screenshots: {
      wide: "A new sale: the amount on the keypad, ready to charge.",
      narrow: "A new sale on a phone.",
    },
    categories: ["business", "finance"],
    orientation: "any",
    worker: "shell",
  },
  wallet: {
    dir: "wallet-web",
    name: "Lataris Wallet",
    short_name: "Wallet",
    description: "The Lataris wallet. Your keys stay in your own wallet service.",
    screenshots: {
      wide: "The wallet's overview: the balance and the latest payments.",
      narrow: "The wallet's overview in a narrow window.",
    },
    categories: ["finance"],
    worker: "shell",
  },
  website: {
    dir: "website",
    name: "Lataris",
    short_name: "Lataris",
    description: "Lataris is proof-of-work money with post-quantum signatures from its first block.",
    screenshots: {
      wide: "Money that outlasts the machine: the Lataris home page.",
      narrow: "The Lataris home page on a phone.",
    },
    categories: ["finance"],
    worker: "site",
  },
  faucet: {
    dir: "faucet-web",
    name: "Lataris Faucet",
    short_name: "Faucet",
    description: "Get testnet LTR from the Lataris faucet.",
    screenshots: null,
    categories: ["finance", "utilities"],
    worker: "none",
  },
};

/** An app's manifest, served from `base` (the site's path, "/" for the apps). */
export function manifestFor(id: PwaAppId, base = "/"): WebAppManifest {
  const app = PWA_APPS[id];
  const shots = app.screenshots;
  return {
    id: base,
    name: app.name,
    short_name: app.short_name,
    description: app.description,
    lang: "en",
    dir: "ltr",
    start_url: base,
    scope: base,
    display: "standalone",
    ...(app.orientation ? { orientation: app.orientation } : {}),
    theme_color: PWA_COLORS.theme,
    background_color: PWA_COLORS.background,
    categories: app.categories,
    icons: MANIFEST_ICONS.map((i) => ({ ...i })),
    screenshots: shots
      ? [
          {
            src: SCREENSHOT_FILES.wide.src,
            sizes: `${SCREENSHOT_FILES.wide.width}x${SCREENSHOT_FILES.wide.height}`,
            type: "image/png",
            form_factor: "wide",
            label: shots.wide,
          },
          {
            src: SCREENSHOT_FILES.narrow.src,
            sizes: `${SCREENSHOT_FILES.narrow.width}x${SCREENSHOT_FILES.narrow.height}`,
            type: "image/png",
            form_factor: "narrow",
            label: shots.narrow,
          },
        ]
      : [],
  };
}

/** The cache names the website's worker keeps at run time. When a new worker takes over it fetches every
 * kept page again into the pages cache (public/sw-pages.js), so a page kept offline names the files of the
 * build that now runs; a page it cannot fetch then is let go, as it would name files no longer kept. */
export const SITE_CACHES = { pages: "ltr-pages", plates: "ltr-plates", fonts: "ltr-fonts" } as const;

/**
 * The options for vite-plugin-pwa (VitePWA(pwaPluginOptions("explorer"))): the manifest, and the worker.
 *
 * - Registration: `injectRegister: false`. The page registers the worker itself with startPwa() from
 *   the kit (a module script: the apps' Content-Security-Policy allows no inline script), which also
 *   offers a waiting version with a "Reload" plate (`registerType: "prompt"`) and never registers inside
 *   the desktop app's window.
 * - "shell" (explorer, point of sale, wallet): the built shell is precached (scripts, styles, fonts, the
 *   page, the favicon; not the screenshots or icons) and every navigation falls back to index.html, except
 *   under /api. Requests under /api go to the network and are never cached; /api/events (the explorer's
 *   live feed) is not even routed, so the browser keeps it as a plain stream.
 * - "site" (the website): each page keeps its own HTML. Pages are network-first, kept in a small cache for
 *   reading offline, and fall back to the designed offline page (offline.html); the start page also falls
 *   back to its own prerendered index.html, precached with the shell, so an installed site always opens
 *   offline. The plates and fonts are cached as they are used (stale-while-revalidate), not precached. A
 *   new worker takes over at once (pages are fetched fresh anyway, so nothing waits on a reload) and fetches
 *   the kept pages again (SITE_CACHES).
 */
export function pwaPluginOptions(id: PwaAppId, base = "/") {
  const app = PWA_APPS[id];
  if (app.worker === "none") throw new Error(`${app.name} has no service worker: use manifestFor() alone`);
  const common = {
    injectRegister: false as const,
    filename: "sw.js",
    manifestFilename: "manifest.webmanifest",
    // The icons are fetched by the browser when it installs; a worker that works offline does not need them.
    includeManifestIcons: false,
    manifest: manifestFor(id, base),
  };
  if (app.worker === "shell") {
    return {
      ...common,
      registerType: "prompt" as const,
      workbox: {
        globPatterns: ["**/*.{js,css,html,woff2}", "favicon.svg"],
        navigateFallback: `${base}index.html`,
        navigateFallbackDenylist: [/^\/api(?:\/|$)/],
        cleanupOutdatedCaches: true,
        // A first visit is controlled at once (nothing older to replace); a later version waits for the
        // "Reload" plate.
        clientsClaim: true,
        skipWaiting: false,
        runtimeCaching: [
          {
            // Written out in full: workbox-build copies the function's text into sw.js.
            urlPattern: ({ url, sameOrigin }: { url: URL; sameOrigin: boolean }) =>
              sameOrigin && url.pathname.startsWith("/api/") && url.pathname !== "/api/events",
            handler: "NetworkOnly" as const,
          },
        ],
      },
    };
  }
  return {
    ...common,
    registerType: "autoUpdate" as const,
    workbox: {
      // The shell the offline page and the kept pages need, and the start page; no other HTML page.
      globPatterns: ["index.html", "offline.html", "assets/*.{js,css}", "favicon.svg"],
      // The precached index.html never answers "/" by itself: the start page stays network-first (its own
      // route below) and the precached copy is only what it falls back to.
      directoryIndex: null,
      navigateFallback: null,
      cleanupOutdatedCaches: true,
      clientsClaim: true,
      skipWaiting: true,
      importScripts: ["sw-pages.js"],
      runtimeCaching: [
        {
          // The start page, the worker's scope itself. Not counted against the kept pages (no expiration): it
          // is always kept, and offline it falls back to the precached copy. Written out in full (no `base`):
          // workbox-build copies the function's text into sw.js.
          urlPattern: ({ request, url }: { request: Request; url: URL }) =>
            request.mode === "navigate" &&
            url.origin + url.pathname === (self as unknown as { registration: { scope: string } }).registration.scope,
          handler: "NetworkFirst" as const,
          options: {
            cacheName: SITE_CACHES.pages,
            networkTimeoutSeconds: 6,
            cacheableResponse: { statuses: [200] },
            precacheFallback: { fallbackURL: `${base}index.html` },
          },
        },
        {
          urlPattern: ({ request }: { request: Request }) => request.mode === "navigate",
          handler: "NetworkFirst" as const,
          options: {
            cacheName: SITE_CACHES.pages,
            networkTimeoutSeconds: 6,
            expiration: { maxEntries: 40 },
            cacheableResponse: { statuses: [200] },
            precacheFallback: { fallbackURL: `${base}offline.html` },
          },
        },
        {
          urlPattern: ({ url, sameOrigin }: { url: URL; sameOrigin: boolean }) =>
            sameOrigin && /\/assets\/[^/]+\.(?:webp|png|jpe?g|avif)$/.test(url.pathname),
          handler: "StaleWhileRevalidate" as const,
          options: {
            cacheName: SITE_CACHES.plates,
            expiration: { maxEntries: 80 },
            cacheableResponse: { statuses: [200] },
          },
        },
        {
          urlPattern: ({ url, sameOrigin }: { url: URL; sameOrigin: boolean }) =>
            sameOrigin && url.pathname.endsWith(".woff2"),
          handler: "StaleWhileRevalidate" as const,
          options: {
            cacheName: SITE_CACHES.fonts,
            expiration: { maxEntries: 8 },
            cacheableResponse: { statuses: [200] },
          },
        },
      ],
    },
  };
}
