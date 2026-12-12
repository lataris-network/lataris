// pinnedServiceWorker(): the browser wallet's pinned service worker, /sw.js (docs: the browser wallet
// design, "Page security and pinning"; the worker itself: src/sw/sw.ts).
//
// Contract
// - Build only. Options: `signersFile`, contrib/release-signers (allowed-signers format, docs/RELEASE.md),
//   relative to the Vite root. Each line allowed the lataris-release namespace (or every namespace) gives
//   one release key; it must be ssh-ed25519 and its name a plain token (it names the release's
//   SHA256SUMS.<name>.sig), else the build fails. An empty file embeds no key: the worker then answers
//   "no-keys" to every release check.
// - After the build (closeBundle, order "post", so after sri() rewrote index.html), it hashes every file of
//   outDir with SHA-384, except /sw.js, /build.json and dot files (.vite/…), and names the build by the
//   SHA-384 (hex) of the lines "<url path> <sha384 base64>\n" sorted by path.
// - It bundles src/sw/sw.ts into <outDir>/sw.js, a classic script (IIFE), with __LTR_PIN__ replaced by
//   {files, build, number, signers}, and writes <outDir>/build.json {hash, number, files} for tools and tests.
// - `number` is the build's number: SOURCE_DATE_EPOCH (the commit's time, scripts/release.sh sets it), else 0
//   for a build that is not a release. The release's signed current.json names the same number
//   (scripts/release-env.sh, release_wallet_files), and the worker accepts no signed release below it
//   (src/sw/manifest.ts): an older signed release is not an update.
// - The page's own bundle cannot hold the hash of the build it belongs to: the page asks the active worker
//   ({type:"build"}, src/sw/tripwire.ts buildHash()).
// - Paths are URL paths as a browser writes them (`new URL(path, origin).pathname`), so the worker
//   matches requests by `url.pathname` as is.

import { createHash } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { build, type Plugin } from "vite";

export interface Signer {
  /** The maintainer's name in the allowed-signers file: the release has SHA256SUMS.<name>.sig. */
  name: string;
  /** `ssh-ed25519 AAAA… <name>` */
  key: string;
}

/** What sw.ts gets as __LTR_PIN__. */
export interface PinData {
  files: Record<string, string>;
  build: string;
  number: number;
  signers: Signer[];
}

const SW_ENTRY = fileURLToPath(new URL("../src/sw/sw.ts", import.meta.url));
const NAMESPACE = "lataris-release";
const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
/** docs/RELEASE.md: no signer may be called macos or wallet (SHA256SUMS.macos and SHA256SUMS.wallet are other files). */
const RESERVED_NAMES = new Set(["macos", "wallet"]);
/** Written by this plugin, never pinned. */
const OWN_FILES = new Set(["sw.js", "build.json"]);

/** Whether `b64` is the SSH wire form of an ssh-ed25519 public key. */
function isEd25519(b64: string): boolean {
  const blob = Buffer.from(b64, "base64");
  if (blob.toString("base64") !== b64 || blob.length !== 51) return false;
  return blob.readUInt32BE(0) === 11 && blob.subarray(4, 15).toString() === "ssh-ed25519" && blob.readUInt32BE(15) === 32;
}

/** The release keys of an allowed-signers file (docs/RELEASE.md, "Keys"). Throws on a line it cannot use. */
export function readSigners(text: string): Signer[] {
  const out: Signer[] = [];
  text.split(/\r?\n/).forEach((raw, i) => {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) return;
    const fail = (why: string) => {
      throw new Error(`release signers, line ${i + 1}: ${why}`);
    };
    const fields = line.split(/\s+/);
    const at = fields.indexOf("ssh-ed25519");
    if (at < 1) return fail("an ssh-ed25519 key is needed (name, options, ssh-ed25519 AAAA…)");
    const name = fields[0] ?? "";
    if (!NAME.test(name) || RESERVED_NAMES.has(name)) return fail(`"${name}" cannot name a .sig file`);
    const namespaces = /(?:^|,)namespaces="([^"]*)"/.exec(fields.slice(1, at).join(" "))?.[1];
    if (namespaces !== undefined && !namespaces.split(",").includes(NAMESPACE)) return;
    const b64 = fields[at + 1] ?? "";
    if (!isEd25519(b64)) return fail("the ssh-ed25519 key does not decode");
    out.push({ name, key: `ssh-ed25519 ${b64} ${name}` });
  });
  return out;
}

/** The build's number: SOURCE_DATE_EPOCH as whole seconds, 0 when it is not set. Anything else is an error. */
export function buildNumber(epoch: string | undefined): number {
  if (epoch === undefined || epoch === "") return 0;
  if (!/^[1-9][0-9]{0,14}$/.test(epoch)) throw new Error(`pinned service worker: SOURCE_DATE_EPOCH '${epoch}' is not a number of seconds`);
  return Number(epoch);
}

/** The SHA-384 of each file by URL path, sorted, and the build's hash. */
export function pinFiles(files: { path: string; bytes: Uint8Array }[]): { files: Record<string, string>; hash: string } {
  const entries = files
    .map((f) => [new URL(f.path, "https://pin.invalid/").pathname, createHash("sha384").update(f.bytes).digest("base64")] as const)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  const hash = createHash("sha384")
    .update(entries.map(([p, h]) => `${p} ${h}\n`).join(""))
    .digest("hex");
  return { files: Object.fromEntries(entries), hash };
}

/** Every file under `dir` but this plugin's own and dot files, as paths relative to `dir` with "/". */
function buildFiles(dir: string): { path: string; bytes: Uint8Array }[] {
  const walk = (d: string): string[] =>
    readdirSync(d, { withFileTypes: true }).flatMap((e) => {
      if (e.name.startsWith(".")) return [];
      const p = join(d, e.name);
      return e.isDirectory() ? walk(p) : e.isFile() ? [p] : [];
    });
  return walk(dir)
    .map((p) => relative(dir, p).split(sep).join("/"))
    .filter((p) => !OWN_FILES.has(p))
    .map((path) => ({ path, bytes: readFileSync(join(dir, path)) }));
}

/** src/sw/sw.ts bundled into one classic script with `pin` embedded. */
export async function bundleServiceWorker(pin: PinData): Promise<string> {
  const result = await build({
    configFile: false,
    root: dirname(SW_ENTRY),
    mode: "production",
    logLevel: "warn",
    publicDir: false,
    define: { __LTR_PIN__: JSON.stringify(pin) },
    build: {
      write: false,
      emptyOutDir: false,
      copyPublicDir: false,
      minify: true,
      target: "es2022",
      modulePreload: false,
      reportCompressedSize: false,
      rolldownOptions: { input: SW_ENTRY, output: { format: "iife", entryFileNames: "sw.js" } },
    },
  });
  for (const out of Array.isArray(result) ? result : [result]) {
    if (!("output" in out)) continue;
    for (const chunk of out.output) if (chunk.type === "chunk" && chunk.isEntry) return chunk.code;
  }
  throw new Error("pinned service worker: the build of src/sw/sw.ts gave no script");
}

export function pinnedServiceWorker(opts: { signersFile: string; number?: number }): Plugin {
  let root = "";
  let outDir = "";
  return {
    name: "ltr:pinned-sw",
    apply: "build",
    configResolved(config) {
      root = config.root;
      outDir = resolve(config.root, config.build.outDir);
    },
    closeBundle: {
      order: "post",
      async handler(error?: Error) {
        if (error) return;
        const signers = readSigners(readFileSync(resolve(root, opts.signersFile), "utf8"));
        const { files, hash } = pinFiles(buildFiles(outDir));
        if (!Object.hasOwn(files, "/index.html")) throw new Error(`pinned service worker: no index.html in ${outDir}`);
        const number = opts.number ?? buildNumber(process.env.SOURCE_DATE_EPOCH);
        const code = await bundleServiceWorker({ files, build: hash, number, signers });
        if (code.includes("__LTR_PIN__")) throw new Error("pinned service worker: __LTR_PIN__ was not replaced");
        writeFileSync(join(outDir, "sw.js"), code);
        writeFileSync(join(outDir, "build.json"), `${JSON.stringify({ hash, number, files }, null, 2)}\n`);
      },
    },
  };
}
