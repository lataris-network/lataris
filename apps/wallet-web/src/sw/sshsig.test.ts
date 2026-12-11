// verifySshsig against signatures made by ssh-keygen itself (fixtures/, made with
// `ssh-keygen -Y sign -n lataris-release -f k SHA256SUMS`; the private keys were thrown away).
import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Unsupported, verifySshsig } from "./sshsig";

const fixture = (name: string) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url));
const text = (name: string) => fixture(name).toString("utf8");

const SUMS = new Uint8Array(fixture("SHA256SUMS"));
const K1 = text("k1.pub").trim();
const K2 = text("k2.pub").trim();
const SIG1 = text("SHA256SUMS.k1.sig");
const SIG2 = text("SHA256SUMS.k2.sig");
const SIG1_UPDATE = text("SHA256SUMS.k1.update.sig");
const SIG2_SHA256 = text("SHA256SUMS.k2.sha256.sig");
const NS = "lataris-release";

/** The armored signature with the byte at `at` of its decoded blob flipped. */
function flipBlob(armored: string, at: number): string {
  const body = armored.split("\n").filter((l) => l && !l.startsWith("-----")).join("");
  const blob = Uint8Array.from(atob(body), (c) => c.charCodeAt(0));
  blob[at] = (blob[at] ?? 0) ^ 1;
  const b64 = btoa(String.fromCharCode(...blob));
  return ["-----BEGIN SSH SIGNATURE-----", ...(b64.match(/.{1,70}/g) ?? []), "-----END SSH SIGNATURE-----", ""].join("\n");
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("verifySshsig", () => {
  it("accepts ssh-keygen's signature and returns the signer's key line", async () => {
    expect(await verifySshsig(SIG1, SUMS, NS, [K1, K2])).toBe(K1);
    expect(await verifySshsig(SIG2, SUMS, NS, [K1, K2])).toBe(K2);
  });

  it("accepts a signature over a SHA-256 hash of the data", async () => {
    expect(await verifySshsig(SIG2_SHA256, SUMS, NS, [K2])).toBe(K2);
  });

  it("accepts key lines in the allowed-signers form (name, options, key)", async () => {
    const line = `k1 namespaces="lataris-release,lataris-update" ${K1.split(" ").slice(0, 2).join(" ")}`;
    expect(await verifySshsig(SIG1, SUMS, NS, [line])).toBe(line);
  });

  it("refuses the data with one byte flipped", async () => {
    const data = SUMS.slice();
    data[10] = (data[10] ?? 0) ^ 1;
    expect(await verifySshsig(SIG1, data, NS, [K1, K2])).toBeNull();
  });

  it("refuses a signature made in another namespace", async () => {
    expect(await verifySshsig(SIG1_UPDATE, SUMS, NS, [K1, K2])).toBeNull();
    expect(await verifySshsig(SIG1, SUMS, "lataris-update", [K1, K2])).toBeNull();
  });

  it("refuses a key not in the list", async () => {
    expect(await verifySshsig(SIG1, SUMS, NS, [K2])).toBeNull();
    expect(await verifySshsig(SIG1, SUMS, NS, [])).toBeNull();
  });

  it("refuses a signature whose signature bytes were changed", async () => {
    // The blob ends with the 64-byte Ed25519 signature.
    const blob = atob(SIG1.split("\n").filter((l) => l && !l.startsWith("-----")).join(""));
    expect(await verifySshsig(flipBlob(SIG1, blob.length - 5), SUMS, NS, [K1])).toBeNull();
  });

  it("refuses a blob whose magic or version is wrong", async () => {
    expect(await verifySshsig(flipBlob(SIG1, 0), SUMS, NS, [K1])).toBeNull();
    expect(await verifySshsig(flipBlob(SIG1, 9), SUMS, NS, [K1])).toBeNull();
  });

  it("refuses what is not an SSH signature", async () => {
    expect(await verifySshsig("", SUMS, NS, [K1])).toBeNull();
    expect(await verifySshsig("-----BEGIN SSH SIGNATURE-----\n!!!!\n-----END SSH SIGNATURE-----\n", SUMS, NS, [K1])).toBeNull();
    expect(await verifySshsig(SIG1.replace(/\n-----END[^\n]*\n?$/, "\n"), SUMS, NS, [K1])).toBeNull();
    const cut = SIG1.split("\n");
    cut.splice(2, 1);
    expect(await verifySshsig(cut.join("\n"), SUMS, NS, [K1])).toBeNull();
  });

  it("throws Unsupported where WebCrypto has no Ed25519", async () => {
    vi.spyOn(crypto.subtle, "importKey").mockRejectedValue(new DOMException("Ed25519", "NotSupportedError"));
    await expect(verifySshsig(SIG1, SUMS, NS, [K1])).rejects.toBeInstanceOf(Unsupported);
  });
});
