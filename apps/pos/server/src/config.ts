// The POS server's settings, from command-line flags and the environment. Loopback by default:
// another address needs --allow-nonloopback and an access token, because whoever reaches the server
// can make invoices on the wallet (never spend: only createinvoice and getinvoice pass). Any
// --allow-host also needs the token: a reverse proxy on this machine connects over loopback, yet
// makes the server reachable from the network. A server reachable from the network also needs TLS:
// its own certificate (--tls-cert, --tls-key) or an HTTPS reverse proxy named with --public-url.
// Over plain HTTP anyone on the shop's network could change the payment address a till shows, so
// that takes --insecure-lan, which the server announces loudly at start.

import { DEFAULT_RPC_PORT, DEFAULT_WALLET_PORT, isNetwork, type Network } from "@ltr/sdk";
import { walletCookiePath } from "@ltr/sdk/node";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { trustedProxyList } from "./signin-limit.js";

export interface PosConfig {
  network: Network;
  /** Address to listen on. */
  host: string;
  port: number;
  /** ltr-walletd's JSON-RPC URL. */
  walletUrl: string;
  /** Its cookie file, read for the first call and again after a 401; or fixed credentials. */
  walletCookie: string | undefined;
  walletUser: string | undefined;
  walletPassword: string | undefined;
  /** When set, a browser must sign in with it once (`/#token=…`). Required off loopback and with --allow-host. */
  accessToken: string | undefined;
  /** Extra names accepted in `Host` (behind a reverse proxy or on a container network). */
  allowHosts: string[];
  /** The address the tills open through a TLS reverse proxy on this machine (`https://till.example.com/`),
   * printed as the link to open; its name is accepted in `Host` as an --allow-host name is. */
  publicUrl: string | undefined;
  /** Reverse proxies whose X-Forwarded-For names the client (--trusted-proxy: addresses or networks). */
  trustedProxies: string[];
  /** The server's own certificate and key files (PEM), when it speaks HTTPS itself. */
  tls: { certFile: string; keyFile: string } | undefined;
  /** Plain HTTP to the network allowed anyway (--insecure-lan): announced at start. */
  insecureLan: boolean;
  /** The built app (apps/pos/dist). */
  staticDir: string;
  /** Seconds a new invoice waits for payment unless the till asks for less (default 900). */
  invoiceExpiry: number;
  /** The most invoices made per minute, against a page that loops (default 30). */
  invoicesPerMinute: number;
}

/** The POS server's default port: the node's RPC port plus six (main 47338, testnet 47438, regtest 47538). */
export function defaultPort(network: Network): number {
  return DEFAULT_RPC_PORT[network] + 6;
}

/** True for a listen address meaning "every address of this machine" (0.0.0.0, ::). */
export function isWildcard(host: string): boolean {
  return ["0.0.0.0", "::", "[::]", "::0", "[::0]", "0:0:0:0:0:0:0:0", "[0:0:0:0:0:0:0:0]"].includes(host);
}

/** True for an address only this machine can reach. */
export function isLoopback(host: string): boolean {
  return host === "localhost" || host === "::1" || host === "[::1]" || /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(host);
}

export const USAGE = `ltr-pos-server: the point-of-sale app's local server

Usage: node apps/pos/server/dist/main.js --network <main|testnet|regtest> [options]

An option's value follows it (--port 47538) or is joined to it with = (--port=47538).

  --network NAME          the wallet's network (required): main, testnet (the public test
                          network, also accepted as devnet, its identifier) or regtest
  --wallet-url URL        ltr-walletd's API (default http://127.0.0.1:<RPC port + 2>/)
  --wallet-cookie FILE    its cookie file (default ~/.lataris/<network>/wallet/.cookie, with
                          devnet as the folder name for testnet)
                          or LTR_WALLET_RPCUSER and LTR_WALLET_RPCPASSWORD in the environment
  --host ADDRESS          listen address (default 127.0.0.1)
  --port N                listen port (default RPC port + 6: main 47338, testnet 47438, regtest 47538)
  --allow-nonloopback     needed for a --host other than loopback; then LTR_POS_ACCESS_TOKEN
                          must be set: at least 32 characters from A-Z a-z 0-9 . _ ~ + / = -,
                          random (for example: export LTR_POS_ACCESS_TOKEN=$(openssl rand -hex 32)),
                          and each browser signs in once with https://<name>/#token=<token>
  --allow-host NAME       also accept this Host name (repeatable): the name or address a till on
                          the network opens, or a reverse proxy's name. Needs
                          LTR_POS_ACCESS_TOKEN, also on loopback. A wildcard --host (0.0.0.0, ::)
                          needs at least one, since the server answers only to the names it knows
  --public-url URL        the https:// address the tills open through a TLS reverse proxy (for
                          example https://till.example.com/): printed as the link to open, and its
                          name accepted as with --allow-host (so it needs LTR_POS_ACCESS_TOKEN).
                          The session cookie of a till that opens it is marked Secure, so its
                          browser never sends it over plain http. A till installs the point of
                          sale as an app only over https:// (or on this machine's loopback)
  --trusted-proxy ADDR    a reverse proxy (an address, or a network as ADDRESS/PREFIX; repeatable,
                          or comma-separated) whose X-Forwarded-For names the client: wrong access
                          tokens are then counted per till, not for every till behind the proxy at
                          once. X-Forwarded-For from any other address is ignored
  --tls-cert FILE         the server's own certificate chain (PEM), with --tls-key: it then speaks
  --tls-key FILE          HTTPS itself, and every session cookie is Secure. Read at start: restart
                          the server after renewing them
  --insecure-lan          serve the network over plain HTTP anyway. A server reachable from other
                          machines (a --host other than loopback, or any --allow-host) needs
                          --tls-cert and --tls-key or --public-url; over plain HTTP anyone on the
                          network can read the token and change the payment address a till shows.
                          For a test on a network you control only
  --static-dir DIR        the built app (default apps/pos/dist)
  --invoice-expiry SECS   how long an invoice waits for payment (default 900, at most 86400)
  --invoices-per-minute N at most this many new invoices a minute (default 30)
`;

/** The name every user interface gives the public test network, whose identifier is devnet. */
export const TESTNET_NAME = "testnet";

/** A --network value as the services name it: testnet is the public test network's name, devnet its
 * identifier (in folders, ports and the wallet service's answers); other values are kept as given. */
export function networkId(name: string | undefined): string | undefined {
  return name === TESTNET_NAME ? "devnet" : name;
}

/** A network as people know it, for what the server prints: testnet for the identifier devnet. */
export function networkName(network: Network): string {
  return network === "devnet" ? TESTNET_NAME : network;
}

export class ConfigError extends Error {
  override name = "ConfigError";
}

function int(name: string, text: string, min: number, max: number): number {
  if (!/^[0-9]+$/.test(text)) throw new ConfigError(`${name} must be a whole number`);
  const n = Number.parseInt(text, 10);
  if (n < min || n > max) throw new ConfigError(`${name} must be from ${min} to ${max}`);
  return n;
}

/** The `Host` a browser sends for the public URL (`till.example.com`, or with its port when it is not the
 * scheme's own), as the server compares it: lower case. */
export function publicHost(publicUrl: string): string {
  return new URL(publicUrl).host.toLowerCase();
}

/**
 * The addresses a browser can open the server at: the public https:// URL first when there is one, then
 * the listen address (unless it is a wildcard) and each --allow-host name, with the port unless the name
 * has its own.
 */
export function serverLinks(
  config: Pick<PosConfig, "host" | "allowHosts"> & { publicUrl?: string | undefined; tls?: PosConfig["tls"] },
  port: number,
): string[] {
  const links: string[] = config.publicUrl === undefined ? [] : [config.publicUrl];
  const scheme = config.tls === undefined ? "http" : "https";
  if (!isWildcard(config.host)) {
    const h = config.host.includes(":") && !config.host.startsWith("[") ? `[${config.host}]` : config.host;
    links.push(`${scheme}://${h}:${port}/`);
  }
  for (const a of config.allowHosts) links.push(/:[0-9]+$/.test(a) ? `${scheme}://${a}/` : `${scheme}://${a}:${port}/`);
  return links;
}

/** The --public-url value as the origin with a closing slash (`https://till.example.com/`). It must be an
 * https:// address with no path, query, fragment or credentials: it is what a till opens and installs. */
function parsePublicUrl(text: string): string {
  let u: URL;
  try {
    u = new URL(text);
  } catch {
    throw new ConfigError(`--public-url ${text} is not a URL`);
  }
  if (u.protocol !== "https:") {
    throw new ConfigError(`--public-url ${text} must be an https:// address (the TLS reverse proxy's)`);
  }
  if (u.username !== "" || u.password !== "" || u.search !== "" || u.hash !== "" || (u.pathname !== "/" && u.pathname !== "")) {
    throw new ConfigError(`--public-url ${text} must be the address alone, like https://till.example.com/`);
  }
  return `${u.origin}/`;
}

/** The options that take a value, given as `--opt value` or `--opt=value`. */
const VALUE_OPTIONS = [
  "--network",
  "--wallet-url",
  "--wallet-cookie",
  "--host",
  "--port",
  "--allow-host",
  "--public-url",
  "--trusted-proxy",
  "--tls-cert",
  "--tls-key",
  "--static-dir",
  "--invoice-expiry",
  "--invoices-per-minute",
];

/** The options that take no value. */
const SWITCHES = ["--allow-nonloopback", "--insecure-lan"];

/** The shortest access token the server takes. */
export const MIN_TOKEN_LENGTH = 32;
/** The least strength a token must show by the size of the character set it uses (bits). */
const MIN_TOKEN_ALPHABET_BITS = 128;
/** The least strength a token must show by how its characters are spread (bits): a random token of the
 * shortest length is above it (about 117 bits on average for 32 hexadecimal characters, none under 89
 * in 400,000 tries), a run of a few characters written out to length is not. */
const MIN_TOKEN_SPREAD_BITS = 80;

/**
 * Why `token` is too weak to guard the server, or `undefined`: shorter than 32 characters, one run of
 * characters repeated, fewer than 128 bits by the size of the character set it uses (hexadecimal counts
 * 4 bits a character, digits about 3.3, mixed letters, digits and symbols about 6.1), or fewer than 80
 * bits by how evenly its characters are spread (their Shannon entropy times the length). A simple
 * estimate: it catches tokens made by hand, never a dictionary phrase; make one with
 * `openssl rand -hex 32`.
 */
export function weakTokenReason(token: string): string | undefined {
  const n = token.length;
  if (n < MIN_TOKEN_LENGTH) return `it must be at least ${MIN_TOKEN_LENGTH} characters`;
  for (let p = 1; p <= n / 2; p += 1) {
    let repeated = true;
    for (let i = p; i < n && repeated; i += 1) repeated = token[i] === token[i - p];
    if (repeated) return "it repeats a shorter run of characters";
  }
  let alphabet: number;
  if (/^[0-9]+$/.test(token)) {
    alphabet = 10;
  } else if (/^[0-9a-f]+$/.test(token) || /^[0-9A-F]+$/.test(token)) {
    alphabet = 16;
  } else {
    alphabet = 0;
    if (/[0-9]/.test(token)) alphabet += 10;
    if (/[a-z]/.test(token)) alphabet += 26;
    if (/[A-Z]/.test(token)) alphabet += 26;
    if (/[^0-9A-Za-z]/.test(token)) alphabet += 7;
  }
  if (n * Math.log2(alphabet) < MIN_TOKEN_ALPHABET_BITS) {
    return `its ${n} characters from a set of ${alphabet} carry fewer than ${MIN_TOKEN_ALPHABET_BITS} bits`;
  }
  const counts = new Map<string, number>();
  for (const c of token) counts.set(c, (counts.get(c) ?? 0) + 1);
  let perChar = 0;
  for (const k of counts.values()) perChar -= (k / n) * Math.log2(k / n);
  if (n * perChar < MIN_TOKEN_SPREAD_BITS) return "its characters repeat too often to be random";
  return undefined;
}

/** True when the server can be reached from other machines: an address other than loopback, or another
 * name in `Host` (a reverse proxy, an address on the network). */
export function reachableFromNetwork(config: Pick<PosConfig, "host" | "allowHosts" | "publicUrl">): boolean {
  return !isLoopback(config.host) || config.allowHosts.length > 0 || config.publicUrl !== undefined;
}

/**
 * What the server says on standard error at start, before anything else: with --insecure-lan, that it
 * serves plain HTTP and what that allows anyone on the network to do.
 */
export function startWarnings(config: Pick<PosConfig, "insecureLan" | "tls">): string[] {
  if (!config.insecureLan || config.tls !== undefined) return [];
  const bar = "!".repeat(78);
  return [
    bar,
    "WARNING: --insecure-lan: this point of sale serves the network over plain HTTP.",
    "Anyone on the shop's network can read the access token and the session cookie, and can change",
    "the payment address and amount a till shows, so customers pay someone else.",
    "Use it only for a test on a network you control. For sales, give the server a certificate",
    "(--tls-cert, --tls-key) or put an HTTPS reverse proxy in front (--public-url https://<name>/).",
    bar,
  ];
}

/** Settings from `argv` (without the program name) and `env`. Throws `ConfigError`. */
export function parseConfig(argv: readonly string[], env: Readonly<Record<string, string | undefined>>): PosConfig {
  const flags = new Map<string, string>();
  const allowHosts: string[] = [];
  const trustedProxies: string[] = [];
  const switches = new Set<string>();
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i] ?? "";
    // `--opt=value` is `--opt value` (a container's command line, a service file), split at the first "=".
    const eq = arg.startsWith("--") ? arg.indexOf("=") : -1;
    const a = eq === -1 ? arg : arg.slice(0, eq);
    const inline = eq === -1 ? undefined : arg.slice(eq + 1);
    if (SWITCHES.includes(a)) {
      if (inline !== undefined) throw new ConfigError(`${a} takes no value`);
      switches.add(a);
      continue;
    }
    if ((a === "--help" || a === "-h") && inline === undefined) throw new ConfigError(USAGE);
    if (!VALUE_OPTIONS.includes(a)) throw new ConfigError(`unknown option ${a}\n\n${USAGE}`);
    let v = inline;
    if (v === undefined) {
      v = argv[i + 1];
      if (v === undefined) throw new ConfigError(`${a} needs a value`);
      i += 1;
    }
    if (a === "--allow-host") allowHosts.push(v.toLowerCase());
    else if (a === "--trusted-proxy") trustedProxies.push(...v.split(",").map((p) => p.trim()).filter((p) => p !== ""));
    else flags.set(a, v);
  }
  try {
    trustedProxyList(trustedProxies);
  } catch (e) {
    throw new ConfigError(`--trusted-proxy ${e instanceof Error ? e.message : String(e)}`);
  }
  const network = networkId(flags.get("--network"));
  if (!isNetwork(network)) throw new ConfigError(`--network must be main, testnet or regtest\n\n${USAGE}`);
  const host = flags.get("--host") ?? "127.0.0.1";
  const accessToken = env.LTR_POS_ACCESS_TOKEN || undefined;
  const publicUrl = flags.has("--public-url") ? parsePublicUrl(flags.get("--public-url") ?? "") : undefined;
  const allowNonLoopback = switches.has("--allow-nonloopback");
  const insecureLan = switches.has("--insecure-lan");
  const certFile = flags.get("--tls-cert");
  const keyFile = flags.get("--tls-key");
  if ((certFile === undefined) !== (keyFile === undefined)) {
    throw new ConfigError("give --tls-cert and --tls-key together: the certificate chain and its private key");
  }
  if (certFile === "" || keyFile === "") throw new ConfigError("--tls-cert and --tls-key need a file");
  const tls = certFile !== undefined && keyFile !== undefined ? { certFile, keyFile } : undefined;
  if (tls !== undefined && insecureLan) {
    throw new ConfigError("--insecure-lan serves plain HTTP, --tls-cert and --tls-key serve HTTPS: give one or the other");
  }
  if (!isLoopback(host)) {
    if (!allowNonLoopback) {
      throw new ConfigError(`--host ${host} is not loopback: pass --allow-nonloopback, and set LTR_POS_ACCESS_TOKEN`);
    }
    if (accessToken === undefined) throw new ConfigError("off loopback, LTR_POS_ACCESS_TOKEN must be set");
  }
  // A reverse proxy on this machine connects over loopback, yet whoever reaches the proxy reaches
  // the server: any other accepted name means the token.
  if (allowHosts.length > 0 && accessToken === undefined) {
    throw new ConfigError(
      "--allow-host makes the server reachable under another name (a reverse proxy, an address on the network): set LTR_POS_ACCESS_TOKEN",
    );
  }
  if (publicUrl !== undefined && accessToken === undefined) {
    throw new ConfigError("--public-url makes the server reachable through a reverse proxy: set LTR_POS_ACCESS_TOKEN");
  }
  if (accessToken !== undefined && accessToken.length < MIN_TOKEN_LENGTH) {
    throw new ConfigError(`LTR_POS_ACCESS_TOKEN must be at least ${MIN_TOKEN_LENGTH} characters`);
  }
  // The token travels in the sign-in link's hash (`#token=…`), read by apps/pos/src/token.ts: only
  // characters that stand in a link unchanged, so the link signs in with exactly this token.
  if (accessToken !== undefined && !/^[A-Za-z0-9._~+/=-]+$/.test(accessToken)) {
    throw new ConfigError(
      "LTR_POS_ACCESS_TOKEN may use only A-Z a-z 0-9 . _ ~ + / = - (it goes in the sign-in link); for example: openssl rand -hex 32",
    );
  }
  const weak = accessToken === undefined ? undefined : weakTokenReason(accessToken);
  if (weak !== undefined) {
    throw new ConfigError(`LTR_POS_ACCESS_TOKEN is too weak: ${weak}. Make a random one: openssl rand -hex 32`);
  }
  // Tills on the network over plain HTTP: anyone on that network can read the token and change the
  // payment address and amount on the way, so it needs TLS, here or in a reverse proxy.
  if (reachableFromNetwork({ host, allowHosts, publicUrl }) && tls === undefined && publicUrl === undefined && !insecureLan) {
    throw new ConfigError(
      "tills on the network would reach this server over plain HTTP, where anyone on that network can read the " +
        "access token and change the payment address a till shows. Give the server a certificate (--tls-cert and " +
        "--tls-key), or put an HTTPS reverse proxy in front and name its address with --public-url https://<name>/ " +
        "(docs/POS.md, \"A shop's server, over HTTPS\"); --insecure-lan serves plain HTTP anyway, for a test only",
    );
  }
  if (isWildcard(host) && allowHosts.length === 0) {
    throw new ConfigError(
      `--host ${host} listens on every address, but the server answers only to the names it knows: ` +
        "pass the name or address the tills open with --allow-host (for example --allow-host 192.168.1.20)",
    );
  }
  const walletUser = env.LTR_WALLET_RPCUSER || undefined;
  const walletPassword = env.LTR_WALLET_RPCPASSWORD || undefined;
  if ((walletUser === undefined) !== (walletPassword === undefined)) {
    throw new ConfigError("set both LTR_WALLET_RPCUSER and LTR_WALLET_RPCPASSWORD, or neither");
  }
  const walletUrl = flags.get("--wallet-url") ?? `http://127.0.0.1:${DEFAULT_WALLET_PORT[network]}/`;
  try {
    const u = new URL(walletUrl);
    if (u.protocol !== "http:" && u.protocol !== "https:") throw new Error("scheme");
  } catch {
    throw new ConfigError(`--wallet-url ${walletUrl} is not an http(s) URL`);
  }
  const here = path.dirname(fileURLToPath(import.meta.url));
  return {
    network,
    host,
    port: flags.has("--port") ? int("--port", flags.get("--port") ?? "", 0, 65_535) : defaultPort(network),
    walletUrl,
    walletCookie:
      walletUser === undefined ? (flags.get("--wallet-cookie") ?? walletCookiePath(network)) : undefined,
    walletUser,
    walletPassword,
    accessToken,
    allowHosts,
    publicUrl,
    trustedProxies,
    tls,
    insecureLan,
    staticDir: path.resolve(flags.get("--static-dir") ?? path.join(here, "..", "..", "dist")),
    invoiceExpiry: flags.has("--invoice-expiry") ? int("--invoice-expiry", flags.get("--invoice-expiry") ?? "", 1, 86_400) : 900,
    invoicesPerMinute: flags.has("--invoices-per-minute")
      ? int("--invoices-per-minute", flags.get("--invoices-per-minute") ?? "", 1, 600)
      : 30,
  };
}
