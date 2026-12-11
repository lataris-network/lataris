// The addresses the site links to outside its own pages: the public repository on GitHub and the public
// testnet's services. Documentation files are linked through sources.ts (SOURCE_BASE), not from here.

/** The public repository. */
export const REPO_URL = "https://github.com/lataris-network/lataris";

/** Every release (the files of the desktop app's own version are linked from release.ts). */
export const RELEASES_URL = `${REPO_URL}/releases`;

/** The project's discussions, the community's place to ask and answer. */
export const COMMUNITY_URL = `${REPO_URL}/discussions`;

/** The wallet in the browser. */
export const WEB_WALLET_URL = "https://wallet.lataris.com";

/** GitHub's private vulnerability reporting for the repository. */
export const REPORT_VULNERABILITY_URL = `${REPO_URL}/security/advisories/new`;

/** The public testnet's services, as contrib/deploy/site.env names their hosts. */
export const TESTNET_SERVICES = {
  explorer: "https://explorer.lataris.com/",
  faucet: "https://faucet.lataris.com/",
  pool: { host: "pool.lataris.com", port: 47450 },
  seeds: ["seed1.lataris.com", "seed2.lataris.com", "seed3.lataris.com"],
} as const;

const env = import.meta.env as Record<string, unknown> | undefined;
const explorer = env?.VITE_LTR_EXPLORER_URL;

/** Where the home page's Explorer link goes: the explorer the build names (scripts/release-env.sh sets
 * https://explorer.lataris.com/), else the Testnet page, which lists the public services. */
export const EXPLORER_URL: string = typeof explorer === "string" && explorer.trim() !== "" ? explorer.trim() : "/testnet#services";
