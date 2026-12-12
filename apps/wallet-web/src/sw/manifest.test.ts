// checkRelease: two distinct embedded keys must have signed the wallet's SHA256SUMS, and it must list the
// served /sw.js as wallet/sw.js and the served /release/current.json, whose build number may not be below the
// running worker's. Fixtures: fixtures/wallet (throwaway keys, signed with
// `ssh-keygen -Y sign -n lataris-release -f k SHA256SUMS`; the private keys were thrown away).
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { checkRelease, parseCurrent, parseSums, type ReleaseInput } from "./manifest";

const fixture = (name: string) => readFileSync(new URL(`./fixtures/wallet/${name}`, import.meta.url));
const text = (name: string) => fixture(name).toString("utf8");
const sha256 = (b: Uint8Array) => createHash("sha256").update(b).digest("hex");

const SUMS = new Uint8Array(fixture("SHA256SUMS"));
const K1 = text("k1.pub").trim();
const K2 = text("k2.pub").trim();
const SIG1 = text("SHA256SUMS.k1.sig");
const SIG2 = text("SHA256SUMS.k2.sig");
const SW = sha256(fixture("sw.js"));
const CURRENT = sha256(fixture("current.json"));
/** The build number in fixtures/wallet/current.json. */
const BUILD = 1795392000;

const good: ReleaseInput = { sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: SW, currentHash: CURRENT, build: BUILD, minBuild: BUILD };
const check = (over: Partial<ReleaseInput>) => checkRelease({ ...good, ...over });

afterEach(() => {
  vi.restoreAllMocks();
});

describe("parseSums", () => {
  it("reads sha256sum lines, text and binary mode, and skips anything else", () => {
    const hash = "ab".repeat(32);
    expect(parseSums(`${hash}  sw.js\n${hash.toUpperCase()} *bin/x.tar.gz\r\n\nnot a line\n${hash}  \n`)).toEqual([
      { hash, name: "sw.js" },
      { hash, name: "bin/x.tar.gz" },
    ]);
  });

  it("reads the fixture", () => {
    expect(parseSums(text("SHA256SUMS")).map((l) => l.name)).toEqual(["wallet/index.html", "wallet/release/current.json", "wallet/sw.js"]);
  });
});

describe("parseCurrent", () => {
  const parse = (s: string) => parseCurrent(new TextEncoder().encode(s));
  it("reads the build number and a plain version", () => {
    expect(parseCurrent(new Uint8Array(fixture("current.json")))).toEqual({ version: "0.2.0", build: BUILD });
    expect(parse('{"build": 5}')).toEqual({ build: 5 });
    expect(parse('{"build": 5, "version": "0.2.0 <b>"}')).toEqual({ build: 5 });
  });

  it("refuses a build number that is missing, not a whole number or not positive", () => {
    for (const s of ['{"version": "0.2.0"}', '{"build": "5"}', '{"build": 1.5}', '{"build": 0}', '{"build": -1}', '{"build": 1e400}', "[]", "null", "nope", ""]) {
      expect(parse(s), s).toBeNull();
    }
    expect(parseCurrent(new Uint8Array([0xff, 0xfe]))).toBeNull();
  });
});

describe("checkRelease", () => {
  it("is signed with two distinct keys, the worker's and the notice's hashes listed, and a build not older", async () => {
    expect(await check({})).toBe("signed");
    expect(await check({ swHash: SW.toUpperCase(), currentHash: CURRENT.toUpperCase() })).toBe("signed");
    expect(await check({ minBuild: 1 })).toBe("signed");
  });

  it("refuses an older signed release: the build must not be below the running worker's", async () => {
    expect(await check({ minBuild: BUILD + 1 })).toBe("unsigned");
  });

  it("refuses a notice without a build number", async () => {
    expect(await check({ build: null })).toBe("unsigned");
  });

  it("is unsigned with one key, even twice", async () => {
    expect(await check({ sigs: [SIG1] })).toBe("unsigned");
    expect(await check({ sigs: [SIG1, SIG1] })).toBe("unsigned");
    // One key listed under two names counts once.
    const k1 = K1.split(" ").slice(0, 2).join(" ");
    expect(await check({ sigs: [SIG1, SIG1], keys: [`${k1} alice`, `${k1} bob`] })).toBe("unsigned");
  });

  it("does not count a signature of another namespace", async () => {
    expect(await check({ sigs: [text("SHA256SUMS.k1.update.sig"), SIG2] })).toBe("unsigned");
  });

  it("does not count a key that is not embedded", async () => {
    expect(await check({ keys: [K2] })).toBe("unsigned");
  });

  it("is unsigned when the sums were changed", async () => {
    const sums = SUMS.slice();
    sums[0] = (sums[0] ?? 0) ^ 1;
    expect(await check({ sums })).toBe("unsigned");
  });

  it("is unsigned when the sums do not list the worker's hash as wallet/sw.js", async () => {
    expect(await check({ swHash: "00".repeat(32) })).toBe("unsigned");
    expect(await check({ swHash: CURRENT })).toBe("unsigned");
    expect(await check({ swHash: "" })).toBe("unsigned");
  });

  it("is unsigned for a validly signed release that names the script as another site's sw.js", async () => {
    const sums = new Uint8Array(fixture("SHA256SUMS.website"));
    const sigs = [text("SHA256SUMS.website.k1.sig"), text("SHA256SUMS.website.k2.sig")];
    // The signatures are good, the line is website/sw.js: only wallet/sw.js counts.
    expect(await check({ sums, sigs })).toBe("unsigned");
  });

  it("is unsigned when the served current.json is not the signed one, or the sums do not list it", async () => {
    expect(await check({ currentHash: "00".repeat(32) })).toBe("unsigned");
    expect(await check({ currentHash: "" })).toBe("unsigned");
    const sums = new Uint8Array(fixture("SHA256SUMS.nocurrent"));
    const sigs = [text("SHA256SUMS.nocurrent.k1.sig"), text("SHA256SUMS.nocurrent.k2.sig")];
    expect(await check({ sums, sigs })).toBe("unsigned");
  });

  it("is no-keys when no key is embedded", async () => {
    expect(await check({ keys: [] })).toBe("no-keys");
  });

  it("is unsupported where WebCrypto has no Ed25519, with or without signatures", async () => {
    vi.spyOn(crypto.subtle, "importKey").mockRejectedValue(new DOMException("Ed25519", "NotSupportedError"));
    expect(await check({})).toBe("unsupported");
    expect(await check({ sums: new Uint8Array(0), sigs: [], swHash: "" })).toBe("unsupported");
  });
});
