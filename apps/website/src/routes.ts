// The site's pages: one table for the router, the navigation, the static build (vite.config.ts writes
// one HTML file per route, so any static host serves every address) and the end-to-end tests.
// Plain data only: vite.config.ts imports this file.

/** The groups of the main navigation, in its order. */
export type Group = "Learn" | "Use" | "Build";

export interface Route {
  /** The address, without the site's base path. */
  path: string;
  /** The page's one h1. */
  h1: string;
  /** The document title, before " · Lataris". */
  title: string;
  /** The link text in the navigation and the footer. */
  label: string;
  /** One sentence for the meta description. */
  description: string;
  /** Its group in the main navigation; null for the home page and the pages only the footer lists. */
  group: Group | null;
}

export const SITE_NAME = "Lataris";

export const ROUTES: readonly Route[] = [
  {
    path: "/",
    h1: "Money that outlasts the machine.",
    title: "Post-quantum money",
    label: "Home",
    description:
      "Lataris is proof-of-work money with post-quantum signatures from its first block: ML-DSA-65 (NIST FIPS 204).",
    group: null,
  },
  {
    path: "/why",
    h1: "Why post-quantum signatures",
    title: "Why Lataris",
    label: "Why Lataris",
    description: "What a quantum computer would put at risk, what it would not, and what Lataris does about it.",
    group: "Learn",
  },
  {
    path: "/how-it-works",
    h1: "How it works",
    title: "How it works",
    label: "How it works",
    description: "Unspent outputs, ML-DSA-65 keys behind a hash, one-minute blocks, ASERT difficulty and versioned outputs.",
    group: "Learn",
  },
  {
    path: "/monetary-policy",
    h1: "Monetary policy",
    title: "Monetary policy",
    label: "Monetary policy",
    description: "The block subsidy, the halvings, the launch period, the total supply, and what a payment weighs and pays.",
    group: "Learn",
  },
  {
    path: "/cryptography",
    h1: "Cryptography",
    title: "Cryptography",
    label: "Cryptography",
    description: "What each primitive protects, what it assumes, and the risk that remains.",
    group: "Learn",
  },
  {
    path: "/security",
    h1: "Security",
    title: "Security",
    label: "Security",
    description: "The independent audit before the main network, what the cryptography protects, and how to report a vulnerability.",
    group: "Learn",
  },
  {
    path: "/download",
    h1: "Download Lataris",
    title: "Download",
    label: "Download",
    description: "The desktop app for Windows, macOS and Linux, and how to check it.",
    group: "Use",
  },
  {
    path: "/wallets",
    h1: "Wallets",
    title: "Wallets",
    label: "Wallets",
    description:
      "The desktop app, the web wallet, payment requests, coin control, recovery words, offline signing and multisig.",
    group: "Use",
  },
  {
    path: "/run-a-node",
    h1: "Run a node",
    title: "Run a node",
    label: "Run a node",
    description: "latarisd from the command line, or the desktop app: networks, pruning, Tor and onion peers.",
    group: "Use",
  },
  {
    path: "/mining",
    h1: "Mining",
    title: "Mining",
    label: "Mining",
    description: "Mining Lataris on CPUs and GPUs, solo or through a pool, and why today’s SHA-256 ASICs cannot mine its 120-byte header.",
    group: "Use",
  },
  {
    path: "/testnet",
    h1: "Testnet",
    title: "Testnet",
    label: "Testnet",
    description: "The public testnet: its seeds, explorer, faucet and pool, how to join it, and how to run its services.",
    group: "Use",
  },
  {
    path: "/developers",
    h1: "Developers",
    title: "Developers",
    label: "Developers",
    description: "The code, the specification, the node and wallet APIs, SDKs for TypeScript, Rust and Python, and how to contribute.",
    group: "Build",
  },
  {
    path: "/status",
    h1: "Service status",
    title: "Status",
    label: "Status",
    description: "The current state of each public service, checked once a minute.",
    group: null,
  },
  {
    path: "/faq",
    h1: "Frequently asked questions",
    title: "FAQ",
    label: "FAQ",
    description: "Short answers: what Lataris is, how to get it, whether the main network is live, how to report a security issue.",
    group: null,
  },
];

export const NOT_FOUND = {
  h1: "Page not found",
  title: "Page not found",
} as const;

/** The main navigation's groups. Status and the FAQ are in the footer only. */
export const GROUPS: readonly Group[] = ["Learn", "Use", "Build"];

/** Sections of a page that the navigation also names under a group: Build lists the specification, the
 * APIs and the SDKs, which are sections of Developers. */
export const NAV_SECTIONS: Readonly<Partial<Record<Group, readonly { label: string; to: string }[]>>> = {
  Build: [
    { label: "Specification", to: "/developers#spec" },
    { label: "APIs", to: "/developers#apis" },
    { label: "SDKs", to: "/developers#sdks" },
  ],
};

/** The route for `path`. Throws for a path that is not in the table (a programming error). */
export function route(path: string): Route {
  const r = ROUTES.find((x) => x.path === path);
  if (!r) throw new Error(`no route ${path}`);
  return r;
}

/** The full document title of a page. */
export function documentTitle(title: string): string {
  return `${title} · ${SITE_NAME}`;
}

/** The file a static host serves for `path` (relative to the build output). */
export function htmlFileFor(path: string): string {
  return path === "/" ? "index.html" : `${path.replace(/^\/+|\/+$/g, "")}/index.html`;
}
