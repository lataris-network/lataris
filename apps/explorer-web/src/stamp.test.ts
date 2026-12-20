import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  hashFile,
  parseStamp,
  type Readable,
  Sha256,
  STAMP_MARKER,
  STAMP_PAYLOAD_LEN,
  STAMP_TAG,
  STAMP_VERSION,
  type StampAnswer,
  stampDigest,
  StampHasher,
  stampPayload,
  toHex,
  verdict,
} from "./stamp";

// The vectors Rust checks too (crates/ltr-primitives/src/stamp.rs), written by scripts/vectors/stamp_ref.py.
interface VectorFile {
  name: string;
  text?: string;
  hex?: string;
  repeat_hex?: string;
  count?: number;
  digest: string;
  payload: string;
}
const VECTORS = JSON.parse(readFileSync(new URL("../../../testdata/wallet/stamp.json", import.meta.url), "utf8")) as {
  tag: string;
  marker_hex: string;
  version: number;
  payload_len: number;
  files: VectorFile[];
  not_stamps: { name: string; program: string }[];
};

function bytesOf(f: VectorFile): Uint8Array {
  if (f.text !== undefined) return new TextEncoder().encode(f.text);
  if (f.hex !== undefined) return Uint8Array.from(Buffer.from(f.hex, "hex"));
  const one = Buffer.from(f.repeat_hex ?? "", "hex");
  return new Uint8Array(f.count ?? 0).fill(one[0] ?? 0);
}

/** A file the page reads in pieces, counting what it read. */
function fakeFile(bytes: Uint8Array): Readable & { reads: number } {
  const f = {
    size: bytes.length,
    reads: 0,
    slice(start: number, end: number) {
      f.reads++;
      const part = bytes.slice(start, end);
      return { arrayBuffer: () => Promise.resolve(part.buffer) };
    },
  };
  return f;
}

describe("SHA-256", () => {
  it("matches the FIPS 180-4 examples and Node's own across the padding edges", () => {
    expect(toHex(new Sha256().update(new TextEncoder().encode("abc")).digest())).toBe(
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );
    expect(toHex(new Sha256().digest())).toBe("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    for (let n = 0; n < 300; n++) {
      const bytes = Uint8Array.from({ length: n }, (_, i) => (i * 31 + n) & 0xff);
      const want = createHash("sha256").update(bytes).digest("hex");
      expect(toHex(new Sha256().update(bytes).digest()), `${n} bytes`).toBe(want);
      // Fed in uneven pieces.
      const h = new Sha256();
      for (let at = 0; at < n; at += 7) h.update(bytes.subarray(at, at + 7));
      expect(toHex(h.digest()), `${n} bytes in pieces`).toBe(want);
    }
  });
});

describe("the stamp format", () => {
  it("is the one of the shared vectors", () => {
    expect(VECTORS.tag).toBe(STAMP_TAG);
    expect(VECTORS.marker_hex).toBe(toHex(STAMP_MARKER));
    expect(VECTORS.version).toBe(STAMP_VERSION);
    expect(VECTORS.payload_len).toBe(STAMP_PAYLOAD_LEN);
    expect(VECTORS.files.length).toBeGreaterThanOrEqual(10);
    for (const f of VECTORS.files) {
      const bytes = bytesOf(f);
      expect(stampDigest(bytes), f.name).toBe(f.digest);
      expect(stampPayload(f.digest), f.name).toBe(f.payload);
      expect(parseStamp(f.payload), f.name).toBe(f.digest);
      const h = new StampHasher();
      for (let at = 0; at < bytes.length; at += 4093) h.update(bytes.subarray(at, at + 4093));
      expect(h.digest(), `${f.name} in pieces`).toBe(f.digest);
    }
    for (const n of VECTORS.not_stamps) expect(parseStamp(n.program), n.name).toBeNull();
    expect(parseStamp("not hex")).toBeNull();
  });

  it("hashes a file in pieces, reports progress and never needs it whole", async () => {
    const million = VECTORS.files.find((f) => f.name === "one million bytes");
    if (million === undefined) throw new Error("vector missing");
    const file = fakeFile(bytesOf(million));
    const seen: number[] = [];
    const digest = await hashFile(file, (s) => seen.push(s), undefined, 65_536);
    expect(digest).toBe(million.digest);
    expect(file.reads).toBe(Math.ceil(1_000_000 / 65_536));
    expect(seen.at(-1)).toBe(1);
    expect(seen.every((s, i) => i === 0 || s >= (seen[i - 1] ?? 0))).toBe(true);
    // An empty file is a file too.
    const empty = VECTORS.files.find((f) => f.name === "empty file");
    expect(await hashFile(fakeFile(new Uint8Array(0)))).toBe(empty?.digest);
  });

  it("stops when asked", async () => {
    const stop = new AbortController();
    stop.abort();
    await expect(hashFile(fakeFile(new Uint8Array(10)), undefined, stop.signal, 4)).rejects.toThrow("stopped");
  });
});

describe("the verdict on an answer", () => {
  const digest = "7e50df86ff91de8a8fa239161db96a67f07cd5ddee4972645ed4eb270b2c24da";
  const confirmed = {
    txid: "aa".repeat(32),
    vout: 1,
    confirmed: true as const,
    block_height: 120,
    block_hash: "bb".repeat(32),
    block_time: 1_766_000_000,
    confirmations: 3,
  };
  const pending = { txid: "cc".repeat(32), vout: 0, confirmed: false as const, first_seen: 1_766_000_100, confirmations: 0 as const };
  const answer = (stamps: StampAnswer["stamps"]): StampAnswer => ({ digest, found: stamps.length > 0, stamps, more: false, tip_height: 122 });

  it("is not found when nothing carries the digest", () => {
    expect(verdict(answer([]), digest)).toEqual({ kind: "not_found" });
  });
  it("is the earliest block when one is confirmed, whatever waits", () => {
    expect(verdict(answer([confirmed, pending]), digest)).toEqual({ kind: "confirmed", first: confirmed, others: 1 });
  });
  it("waits for a block when only the mempool has it", () => {
    expect(verdict(answer([pending]), digest)).toEqual({ kind: "pending", first: pending });
  });
  it("trusts no answer for another digest", () => {
    expect(verdict({ ...answer([confirmed]), digest: "00".repeat(32) }, digest)).toEqual({ kind: "not_found" });
    expect(verdict(answer([confirmed]), digest.toUpperCase()).kind).toBe("confirmed");
  });
});
