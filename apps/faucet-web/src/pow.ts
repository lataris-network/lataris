// The faucet's proof-of-work stamp (bins/ltr-faucet/src/stamp.rs): find a nonce such that
// SHA-256(challenge ‖ address ‖ nonce as 8 bytes little-endian) starts with `bits` zero bits,
// where `challenge` is the server's bytes (hex-decoded) and `address` the lowercase address.

import { leadingZeroBits, Midstate } from "./sha256";

export function hexToBytes(hex: string): Uint8Array {
  if (hex.length % 2 !== 0 || !/^[0-9a-fA-F]*$/.test(hex)) throw new Error("not hex");
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
  return out;
}

/** The fixed part of the hashed message. */
export function stampPrefix(challengeHex: string, address: string): Uint8Array {
  const c = hexToBytes(challengeHex);
  const a = new TextEncoder().encode(address.toLowerCase());
  const out = new Uint8Array(c.length + a.length);
  out.set(c);
  out.set(a, c.length);
  return out;
}

/** A search over nonces `start, start + 1, …`, run a slice at a time. */
export class StampSearch {
  private readonly mid: Midstate;
  private readonly nonce = new Uint8Array(8);
  private readonly view = new DataView(this.nonce.buffer);
  private lo: number;
  private hi: number;
  /** Hashes tried so far. */
  tried = 0;

  constructor(
    challengeHex: string,
    address: string,
    private readonly bits: number,
    start = 0,
  ) {
    this.mid = new Midstate(stampPrefix(challengeHex, address), 8);
    this.lo = start >>> 0;
    this.hi = Math.floor(start / 0x1_0000_0000) >>> 0;
  }

  /** Try up to `count` nonces; the nonce (decimal) when one meets the difficulty. */
  step(count: number): string | null {
    for (let i = 0; i < count; i++) {
      this.view.setUint32(0, this.lo, true);
      this.view.setUint32(4, this.hi, true);
      const h = this.mid.hash(this.nonce);
      this.tried++;
      if (leadingZeroBits(h) >= this.bits) {
        return ((BigInt(this.hi) << 32n) | BigInt(this.lo)).toString();
      }
      this.lo = (this.lo + 1) >>> 0;
      if (this.lo === 0) this.hi = (this.hi + 1) >>> 0;
    }
    return null;
  }
}

/** The average number of hashes a stamp of `bits` takes. */
export function expectedHashes(bits: number): number {
  return 2 ** bits;
}

/** Messages between the page and the worker. */
export interface SolveRequest {
  challenge: string;
  address: string;
  bits: number;
}
export type SolveMessage =
  | { type: "progress"; tried: number }
  | { type: "done"; nonce: string; tried: number }
  | { type: "error"; message: string };
