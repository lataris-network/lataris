// The addresses the site links to outside its own pages: the public repository on GitHub, the main network's
// wallet and explorer, and the public testnet's services. Documentation files are linked through sources.ts
// (SOURCE_BASE), not from here.

/** The public repository. */
export const REPO_URL = "https://github.com/lataris-network/lataris";

/** Every release (the files of the desktop app's own version are linked from release.ts). */
export const RELEASES_URL = `${REPO_URL}/releases`;

/** The project's discussions, the community's place to ask and answer. */
export const COMMUNITY_URL = `${REPO_URL}/discussions`;

/** The project's issues: bugs and requests. */
export const ISSUES_URL = `${REPO_URL}/issues`;

/** The project's channels on other services. The Community page lists them, and no other page links to them:
 * a channel that is not here is not the project's. */
export const CHANNELS = {
  x: "https://x.com/latarisnetwork",
  /** One invitation that adds both the announcement channel and the chat. */
  telegramBoth: "https://t.me/addlist/OprPWhfrIlFmMWQ0",
  telegramChannel: "https://t.me/lataris_network",
  telegramChat: "https://t.me/lataris_chat",
  discord: "https://discord.gg/2T7rsguzX",
} as const;

/** The main network's wallet in the browser. */
export const WEB_WALLET_URL = "https://wallet.lataris.com";

/** The Testnet's wallet in the browser, for test coins (docs/TESTNET.md, contrib/deploy/README.md). */
export const TESTNET_WALLET_URL = "https://testnet-wallet.lataris.com";

/** The main network's explorer. */
export const MAIN_EXPLORER_URL = "https://explorer.lataris.com/";

/** The main network explorer's Network page. */
export const NETWORK_PAGE_URL = `${MAIN_EXPLORER_URL}network`;

/** The DNS seeds both networks look up (docs/LAUNCH.md): each network dials them on its own port. */
export const SEEDS = ["seed1.lataris.com", "seed2.lataris.com", "seed3.lataris.com"] as const;

/** GitHub's private vulnerability reporting for the repository. */
export const REPORT_VULNERABILITY_URL = `${REPO_URL}/security/advisories/new`;

/** The testnet's mining pool, as contrib/deploy/README.md names it (`POOL_HOST` of contrib/deploy/site.testnet.env). */
export const TESTNET_POOL = { host: "testnet-pool.lataris.com", port: 47450 } as const;

/** Whether that pool runs. The Mining and Testnet pages name and link it only while this is true: set it to true when
 * its DNS name and server are up, and both pages show it again (the pool protocol's own section of Mining stays
 * either way). */
export const TESTNET_POOL_RUNS: boolean = false;

/** The public testnet's services, as contrib/deploy/site.env names their hosts. The testnet's explorer has a
 * host of its own, so that explorer.lataris.com is the main network's. `pool` is null while no pool runs. */
export const TESTNET_SERVICES = {
  explorer: "https://testnet-explorer.lataris.com/",
  wallet: TESTNET_WALLET_URL,
  faucet: "https://faucet.lataris.com/",
  pool: TESTNET_POOL_RUNS ? TESTNET_POOL : null,
  seeds: SEEDS,
} as const;

const env = import.meta.env as Record<string, unknown> | undefined;
const explorer = env?.VITE_LTR_EXPLORER_URL;

/** Where the Explorer links go: the explorer the build names (scripts/release-env.sh sets
 * https://explorer.lataris.com/), else the main network's. */
export const EXPLORER_URL: string = typeof explorer === "string" && explorer.trim() !== "" ? explorer.trim() : MAIN_EXPLORER_URL;
