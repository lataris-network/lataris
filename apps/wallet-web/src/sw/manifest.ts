// Is the build this site serves now a signed release? The release's SHA256SUMS (sha256sum format) must
// carry SSH signatures (namespace lataris-release) by at least two distinct keys built into the service
// worker, and list the served /sw.js (a line whose file name is sw.js, in any folder) with its SHA-256.
// The worker's script holds the SHA-384 of every other file of its build, so signing /sw.js signs them
// all. docs/RELEASE.md describes the files; sw.ts fetches them.

import { assertEd25519, keyBlob, Unsupported, verifySshsig } from "./sshsig";

/**
 * - `signed`: two distinct embedded keys signed SHA256SUMS, and it lists the served /sw.js.
 * - `unsigned`: anything less (or the release files could not be fetched).
 * - `no-keys`: the build embeds no release key (none exist yet).
 * - `unsupported`: this browser's WebCrypto has no Ed25519, so nothing can be checked.
 */
export type ReleaseStatus = "signed" | "unsigned" | "no-keys" | "unsupported";

export const RELEASE_NAMESPACE = "lataris-release";
/** Distinct keys a release needs (docs/RELEASE.md: `--verify` asks the same). */
export const MIN_SIGNERS = 2;
/** The service worker's file name in SHA256SUMS. */
const SW_NAME = "sw.js";

export interface SumsLine {
  /** SHA-256, lower-case hex. */
  hash: string;
  name: string;
}

/** The lines of a sha256sum file (`<hex>  name`, or `<hex> *name` in binary mode); other lines are skipped. */
export function parseSums(text: string): SumsLine[] {
  return text.split(/\r?\n/).flatMap((line) => {
    const m = /^([0-9a-fA-F]{64}) [ *](.+)$/.exec(line);
    return m?.[1] && m[2] ? [{ hash: m[1].toLowerCase(), name: m[2] }] : [];
  });
}

export interface ReleaseInput {
  /** SHA256SUMS, the exact bytes served. */
  sums: Uint8Array;
  /** The armored signatures fetched (SHA256SUMS.<name>.sig). */
  sigs: string[];
  /** The embedded release keys (`ssh-ed25519 AAAA… name`). */
  keys: string[];
  /** SHA-256 (hex) of the /sw.js the site serves now. */
  swHash: string;
}

export async function checkRelease(input: ReleaseInput): Promise<ReleaseStatus> {
  const { sums, sigs, keys, swHash } = input;
  if (keys.length === 0) return "no-keys";
  const signers = new Set<string>();
  try {
    await assertEd25519(keys);
    for (const sig of sigs) {
      const line = await verifySshsig(sig, sums, RELEASE_NAMESPACE, keys);
      const blob = line === null ? null : keyBlob(line);
      // The key itself, not its line: one key listed under two names counts once.
      if (blob !== null) signers.add(blob.join());
    }
  } catch (e) {
    if (e instanceof Unsupported) return "unsupported";
    throw e;
  }
  if (signers.size < MIN_SIGNERS) return "unsigned";
  let text: string;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(sums);
  } catch {
    return "unsigned";
  }
  const want = swHash.toLowerCase();
  const listed = parseSums(text).some((l) => l.hash === want && l.name.split("/").pop() === SW_NAME);
  return listed ? "signed" : "unsigned";
}
