// Where the site's documentation links point: the public repository's files on GitHub.
//
// Every documentation link is SOURCE_BASE followed by a path relative to the repository root (for example
// "docs/SPEC.md"). VITE_LTR_SOURCE_BASE overrides the base when building (scripts/release-env.sh sets the
// same default); a directory is served under GitHub's /tree/ where a file is under /blob/. This is the only
// place the base is set, and links.test.ts checks that every path the site links to exists in the
// repository.
const env = import.meta.env as Record<string, unknown> | undefined;
const configured = env?.VITE_LTR_SOURCE_BASE;

/** The default base: the repository's main branch on GitHub. */
export const DEFAULT_SOURCE_BASE = "https://github.com/lataris-network/lataris/blob/main/";

export const SOURCE_BASE: string = withSlash(
  typeof configured === "string" && configured.trim() !== "" ? configured.trim() : DEFAULT_SOURCE_BASE,
);

function withSlash(base: string): string {
  return base.endsWith("/") ? base : `${base}/`;
}

/** The base for a directory: GitHub shows a directory under /tree/ and a file under /blob/. */
export function treeBase(base: string = SOURCE_BASE): string {
  return withSlash(base).replace(/\/blob\/([^/]+\/)$/, "/tree/$1");
}

/** The URL of a repository path (`dir` for a directory). The path must be relative to the repository root
 * and stay inside it. */
export function sourceUrl(path: string, base: string = SOURCE_BASE, dir = false): string {
  if (path === "" || path.startsWith("/") || path.includes("\\") || path.split("/").some((p) => p === ".." || p === ".")) {
    throw new Error(`not a repository path: ${path}`);
  }
  return `${dir ? treeBase(base) : withSlash(base)}${path.split("/").map(encodeURIComponent).join("/")}`;
}

interface Doc {
  path: string;
  title: string;
  /** A directory, linked under /tree/. */
  dir?: boolean;
}

/**
 * The documents the pages link to, each by a plain name. A page never shows the path: it links with
 * <DocLink doc="…">, in words. links.test.ts checks that every path exists and that every entry is used.
 */
export const DOCS = {
  docs: { path: "docs", title: "Documentation", dir: true },
  spec: { path: "docs/SPEC.md", title: "Specification" },
  threatModel: { path: "docs/THREAT_MODEL.md", title: "Threat model" },
  cryptography: { path: "docs/CRYPTOGRAPHY.md", title: "The cryptography reference" },
  security: { path: "SECURITY.md", title: "The security policy" },
  benchmarks: { path: "docs/BENCHMARKS.md", title: "Benchmarks" },
  economics: { path: "docs/ECONOMICS.md", title: "The economics paper" },
  launch: { path: "docs/LAUNCH.md", title: "Launch principles" },
  rescue: { path: "docs/lips/draft-rescue.md", title: "The rescue draft" },
  node: { path: "docs/NODE.md", title: "The node guide" },
  rpc: { path: "docs/RPC.md", title: "Node API" },
  wallet: { path: "docs/WALLET.md", title: "Wallet guide" },
  pay: { path: "docs/PAY.md", title: "The pay page guide" },
  swaps: { path: "docs/SWAPS.md", title: "Swaps guide" },
  sdk: { path: "docs/SDK.md", title: "SDK guide" },
  release: { path: "docs/RELEASE.md", title: "Release guide" },
  testnet: { path: "docs/TESTNET.md", title: "Testnet guide" },
  mining: { path: "docs/MINING.md", title: "Mining guide" },
  pool: { path: "docs/POOL.md", title: "Pool protocol" },
  contributing: { path: "CONTRIBUTING.md", title: "Contributing" },
  lip: { path: "docs/LIP.md", title: "The LIP process" },
} as const satisfies Record<string, Doc>;

export type DocKey = keyof typeof DOCS;

/** The URL of a document of DOCS. */
export function docUrl(doc: DocKey, base: string = SOURCE_BASE): string {
  const d: Doc = DOCS[doc];
  return sourceUrl(d.path, base, d.dir === true);
}
