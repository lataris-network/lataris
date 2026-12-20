// File stamps (docs/EXPLORER.md, "File stamps"; the format is ltr-primitives' `stamp` module): a stamp is a
// data-carrier output whose program is "LTRS" ‖ 0x01 ‖ TaggedHash("LTR/stamp", file), with
// TaggedHash(tag, x) = SHA256(SHA256(tag) ‖ SHA256(tag) ‖ x) ([HASH-1]). The page works the digest out here, in
// the browser, reading the file in pieces, and asks the explorer only for the digest: the file is never uploaded.
// SHA-256 is written out below (FIPS 180-4) rather than taken from WebCrypto, which hashes only a whole buffer
// (a large file would have to fit in memory at once) and is missing on a page served over plain HTTP. The shared
// vectors (testdata/wallet/stamp.json, scripts/vectors/stamp_ref.py) check it against Python and Rust.

const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
  0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
  0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
  0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
  0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
  0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

const INIT = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

/** Incremental SHA-256 (FIPS 180-4). */
export class Sha256 {
  private readonly h = Uint32Array.from(INIT);
  private readonly w = new Uint32Array(64);
  private readonly block = new Uint8Array(64);
  private filled = 0;
  /** Bytes absorbed so far (a Number: exact up to 2^53 bytes, far past any file a browser reads). */
  private length = 0;
  private done = false;

  update(data: Uint8Array): this {
    if (this.done) throw new Error("sha256: already finished");
    let at = 0;
    this.length += data.length;
    if (this.filled > 0) {
      const take = Math.min(64 - this.filled, data.length);
      this.block.set(data.subarray(0, take), this.filled);
      this.filled += take;
      at = take;
      if (this.filled < 64) return this;
      this.compress(this.block, 0);
      this.filled = 0;
    }
    for (; at + 64 <= data.length; at += 64) this.compress(data, at);
    if (at < data.length) {
      this.block.set(data.subarray(at), 0);
      this.filled = data.length - at;
    }
    return this;
  }

  digest(): Uint8Array {
    if (this.done) throw new Error("sha256: already finished");
    const bits = this.length * 8;
    const tail = new Uint8Array(this.filled < 56 ? 64 : 128);
    tail.set(this.block.subarray(0, this.filled));
    tail[this.filled] = 0x80;
    const view = new DataView(tail.buffer);
    view.setUint32(tail.length - 8, Math.floor(bits / 0x1_0000_0000));
    view.setUint32(tail.length - 4, bits >>> 0);
    for (let at = 0; at < tail.length; at += 64) this.compress(tail, at);
    this.done = true;
    const out = new Uint8Array(32);
    const o = new DataView(out.buffer);
    for (let i = 0; i < 8; i++) o.setUint32(i * 4, this.h[i] ?? 0);
    return out;
  }

  private compress(bytes: Uint8Array, at: number): void {
    const w = this.w;
    for (let i = 0; i < 16; i++) {
      const j = at + i * 4;
      w[i] = (((bytes[j] ?? 0) << 24) | ((bytes[j + 1] ?? 0) << 16) | ((bytes[j + 2] ?? 0) << 8) | (bytes[j + 3] ?? 0)) >>> 0;
    }
    for (let i = 16; i < 64; i++) {
      const a = w[i - 15] ?? 0;
      const b = w[i - 2] ?? 0;
      const s0 = ((a >>> 7) | (a << 25)) ^ ((a >>> 18) | (a << 14)) ^ (a >>> 3);
      const s1 = ((b >>> 17) | (b << 15)) ^ ((b >>> 19) | (b << 13)) ^ (b >>> 10);
      w[i] = ((w[i - 16] ?? 0) + s0 + (w[i - 7] ?? 0) + s1) >>> 0;
    }
    const h = this.h;
    let a = h[0] ?? 0;
    let b = h[1] ?? 0;
    let c = h[2] ?? 0;
    let d = h[3] ?? 0;
    let e = h[4] ?? 0;
    let f = h[5] ?? 0;
    let g = h[6] ?? 0;
    let hh = h[7] ?? 0;
    for (let i = 0; i < 64; i++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
      const ch = (e & f) ^ (~e & g);
      const t1 = (hh + S1 + ch + (K[i] ?? 0) + (w[i] ?? 0)) >>> 0;
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) >>> 0;
      hh = g;
      g = f;
      f = e;
      e = (d + t1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (t1 + t2) >>> 0;
    }
    h[0] = ((h[0] ?? 0) + a) >>> 0;
    h[1] = ((h[1] ?? 0) + b) >>> 0;
    h[2] = ((h[2] ?? 0) + c) >>> 0;
    h[3] = ((h[3] ?? 0) + d) >>> 0;
    h[4] = ((h[4] ?? 0) + e) >>> 0;
    h[5] = ((h[5] ?? 0) + f) >>> 0;
    h[6] = ((h[6] ?? 0) + g) >>> 0;
    h[7] = ((h[7] ?? 0) + hh) >>> 0;
  }
}

/** The tag of a stamp's digest. */
export const STAMP_TAG = "LTR/stamp";
/** The first bytes of a stamp's program: "LTRS". */
export const STAMP_MARKER = new Uint8Array([0x4c, 0x54, 0x52, 0x53]);
/** The format version after the marker. */
export const STAMP_VERSION = 1;
/** A stamp's program length. */
export const STAMP_PAYLOAD_LEN = 37;

export function toHex(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += b.toString(16).padStart(2, "0");
  return s;
}

export function fromHex(hex: string): Uint8Array | null {
  if (hex.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hex)) return null;
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  return out;
}

/** The digest of a file fed in pieces. */
export class StampHasher {
  private readonly sha = new Sha256();
  constructor() {
    const tag = new Sha256().update(new TextEncoder().encode(STAMP_TAG)).digest();
    this.sha.update(tag).update(tag);
  }
  update(bytes: Uint8Array): this {
    this.sha.update(bytes);
    return this;
  }
  /** The digest, as 64 lower-case hex characters. */
  digest(): string {
    return toHex(this.sha.digest());
  }
}

/** The digest of `bytes`, whole. */
export function stampDigest(bytes: Uint8Array): string {
  return new StampHasher().update(bytes).digest();
}

/** The data-carrier program of the stamp of `digest` (64 hex characters), as hex. */
export function stampPayload(digest: string): string {
  return `${toHex(STAMP_MARKER)}${STAMP_VERSION.toString(16).padStart(2, "0")}${digest.toLowerCase()}`;
}

/** The digest a data-carrier program (hex) stamps, or null when it is not a stamp. */
export function parseStamp(programHex: string): string | null {
  const p = fromHex(programHex);
  if (p === null || p.length !== STAMP_PAYLOAD_LEN) return null;
  for (let i = 0; i < STAMP_MARKER.length; i++) if (p[i] !== STAMP_MARKER[i]) return null;
  if (p[STAMP_MARKER.length] !== STAMP_VERSION) return null;
  return toHex(p.subarray(STAMP_MARKER.length + 1));
}

/** How much of a file is read at a time. */
export const CHUNK = 4 * 1024 * 1024;

/** The parts of a `Blob` (a `File`) the page reads; a test gives its own. */
export interface Readable {
  size: number;
  slice(start: number, end: number): { arrayBuffer(): Promise<ArrayBuffer> };
}

/** The digest of a file, read here in pieces of `chunk` bytes; `progress` gets the share read (0 to 1). Never
 * sends the file anywhere. `signal` stops it (an `AbortError`). */
export async function hashFile(
  file: Readable,
  progress?: (share: number) => void,
  signal?: AbortSignal,
  chunk = CHUNK,
): Promise<string> {
  const h = new StampHasher();
  for (let at = 0; at < file.size; at += chunk) {
    if (signal?.aborted) throw new DOMException("stopped", "AbortError");
    const end = Math.min(file.size, at + chunk);
    h.update(new Uint8Array(await file.slice(at, end).arrayBuffer()));
    progress?.(end / file.size);
  }
  progress?.(1);
  return h.digest();
}

/** One stamp as `/api/stamp/<digest>` lists it (docs/EXPLORER.md). */
export type StampEntry =
  | {
      txid: string;
      vout: number;
      confirmed: true;
      block_height: number;
      block_hash: string;
      block_time: number;
      confirmations: number;
    }
  | { txid: string; vout: number; confirmed: false; first_seen: number | null; confirmations: 0 };

export interface StampAnswer {
  digest: string;
  found: boolean;
  /** The earliest confirmed first, then those waiting in the mempool; at most 20. */
  stamps: StampEntry[];
  /** More confirmed stamps exist than are listed. */
  more: boolean;
  tip_height: number;
}

/** What the page says about an answer: not found, found waiting for a block, or found in a block (the
 * earliest, which is the proof). An answer for another digest is not trusted. */
export type Verdict =
  | { kind: "not_found" }
  | { kind: "pending"; first: StampEntry & { confirmed: false } }
  | { kind: "confirmed"; first: StampEntry & { confirmed: true }; others: number };

export function verdict(answer: StampAnswer, digest: string): Verdict {
  if (answer.digest.toLowerCase() !== digest.toLowerCase()) return { kind: "not_found" };
  const confirmed = answer.stamps.filter((s): s is StampEntry & { confirmed: true } => s.confirmed);
  const first = confirmed[0];
  if (first !== undefined) return { kind: "confirmed", first, others: answer.stamps.length - 1 };
  const pending = answer.stamps.find((s): s is StampEntry & { confirmed: false } => !s.confirmed);
  if (pending !== undefined) return { kind: "pending", first: pending };
  return { kind: "not_found" };
}
