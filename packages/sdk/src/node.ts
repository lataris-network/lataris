// `@ltr/sdk/node`: what only a server can do. Reading the services' cookie files, which hold the
// keys to their whole API (the wallet's can spend), so this entry point is never bundled for a page.

import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import path from "node:path";
import { CredentialsError } from "./errors.js";
import type { Network } from "./network.js";
import type { CredentialSource, Credentials } from "./rpc.js";

/** `~/.lataris`, the services' default base directory. */
export function defaultDataDir(): string {
  return path.join(homedir(), ".lataris");
}

/** The node's cookie file: `<datadir>/<network>/.cookie`. */
export function nodeCookiePath(network: Network, dataDir: string = defaultDataDir()): string {
  return path.join(dataDir, network, ".cookie");
}

/** The wallet service's cookie file: `<walletdir>/.cookie`, by default `<datadir>/<network>/wallet/.cookie`. */
export function walletCookiePath(network: Network, walletDir?: string, dataDir: string = defaultDataDir()): string {
  return path.join(walletDir ?? path.join(dataDir, network, "wallet"), ".cookie");
}

/** Credentials from a cookie file's text (`__cookie__:<hex>`, or any `user:password`). */
export function parseCookie(text: string): Credentials {
  const line = text.trim();
  const colon = line.indexOf(":");
  if (colon < 1 || colon === line.length - 1 || /[\r\n]/.test(line)) {
    throw new CredentialsError("the cookie file does not hold one user:password line");
  }
  return { username: line.slice(0, colon), password: line.slice(colon + 1) };
}

/** Read a cookie file. `CredentialsError` when it is missing or malformed (is the service running?). */
export async function readCookie(file: string): Promise<Credentials> {
  let text: string;
  try {
    text = await readFile(file, "utf8");
  } catch (cause) {
    throw new CredentialsError(`cannot read ${file}: is the service running, and is this its data directory?`, {
      cause,
    });
  }
  return parseCookie(text);
}

/**
 * A credential source that reads `file` for the first call and again after a 401, so a client
 * follows a service that restarted (and wrote a new cookie) without being restarted itself.
 */
export function cookieAuth(file: string): CredentialSource {
  return () => readCookie(file);
}
