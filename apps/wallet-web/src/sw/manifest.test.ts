// checkRelease: two distinct embedded keys must have signed SHA256SUMS, and SHA256SUMS must list the
// served /sw.js. Fixtures as in sshsig.test.ts.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { checkRelease, parseSums } from "./manifest";

const fixture = (name: string) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url));
const text = (name: string) => fixture(name).toString("utf8");

const SUMS = new Uint8Array(fixture("SHA256SUMS"));
const K1 = text("k1.pub").trim();
const K2 = text("k2.pub").trim();
const SIG1 = text("SHA256SUMS.k1.sig");
const SIG2 = text("SHA256SUMS.k2.sig");
const SIG1_UPDATE = text("SHA256SUMS.k1.update.sig");
/** SHA-256 of fixtures/sw.js, the line SHA256SUMS names sw.js. */
const SW = createHash("sha256").update(fixture("sw.js")).digest("hex");
/** SHA-256 of another file SHA256SUMS lists (the server tarball). */
const TARBALL = "db54a0dc0e228817bfd5fe0b45b84e7bf15e9459baca4c358a981c2b9cdfdc8a";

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
    expect(parseSums(text("SHA256SUMS"))).toEqual([
      { hash: SW, name: "sw.js" },
      { hash: TARBALL, name: "lataris-0.2.0-x86_64-unknown-linux-gnu.tar.gz" },
    ]);
  });
});

describe("checkRelease", () => {
  it("is signed with two distinct keys and the worker's hash listed", async () => {
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: SW })).toBe("signed");
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: SW.toUpperCase() })).toBe("signed");
  });

  it("is unsigned with one key, even twice", async () => {
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1], keys: [K1, K2], swHash: SW })).toBe("unsigned");
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG1], keys: [K1, K2], swHash: SW })).toBe("unsigned");
    // One key listed under two names counts once.
    const k1 = K1.split(" ").slice(0, 2).join(" ");
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG1], keys: [`${k1} alice`, `${k1} bob`], swHash: SW })).toBe(
      "unsigned",
    );
  });

  it("does not count a signature of another namespace", async () => {
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1_UPDATE, SIG2], keys: [K1, K2], swHash: SW })).toBe("unsigned");
  });

  it("does not count a key that is not embedded", async () => {
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K2], swHash: SW })).toBe("unsigned");
  });

  it("is unsigned when the sums were changed", async () => {
    const sums = SUMS.slice();
    sums[0] = (sums[0] ?? 0) ^ 1;
    expect(await checkRelease({ sums, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: SW })).toBe("unsigned");
  });

  it("is unsigned when SHA256SUMS does not list the worker's hash as sw.js", async () => {
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: "00".repeat(32) })).toBe(
      "unsigned",
    );
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: TARBALL })).toBe("unsigned");
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: "" })).toBe("unsigned");
  });

  it("is no-keys when no key is embedded", async () => {
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [], swHash: SW })).toBe("no-keys");
  });

  it("is unsupported where WebCrypto has no Ed25519, with or without signatures", async () => {
    vi.spyOn(crypto.subtle, "importKey").mockRejectedValue(new DOMException("Ed25519", "NotSupportedError"));
    expect(await checkRelease({ sums: SUMS, sigs: [SIG1, SIG2], keys: [K1, K2], swHash: SW })).toBe("unsupported");
    expect(await checkRelease({ sums: new Uint8Array(0), sigs: [], keys: [K1, K2], swHash: "" })).toBe("unsupported");
  });
});
