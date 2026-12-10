// SHA-256 (FIPS 180-4) on 32-bit words, with a precomputed "midstate" for a fixed prefix, so a
// proof-of-work search hashes only the last one or two blocks per nonce. WebCrypto's digest() is
// asynchronous per call, far too slow for millions of hashes.

const K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

const H0 = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

/** One compression of the 16 big-endian words at `block[offset..offset + 16]` into `state`. */
export function compress(state: Uint32Array, block: Uint32Array, offset: number, w: Uint32Array): void {
  for (let i = 0; i < 16; i++) w[i] = block[offset + i]!;
  for (let i = 16; i < 64; i++) {
    const x = w[i - 15]!;
    const y = w[i - 2]!;
    const s0 = ((x >>> 7) | (x << 25)) ^ ((x >>> 18) | (x << 14)) ^ (x >>> 3);
    const s1 = ((y >>> 17) | (y << 15)) ^ ((y >>> 19) | (y << 13)) ^ (y >>> 10);
    w[i] = (w[i - 16]! + s0 + w[i - 7]! + s1) | 0;
  }
  let a = state[0]!;
  let b = state[1]!;
  let c = state[2]!;
  let d = state[3]!;
  let e = state[4]!;
  let f = state[5]!;
  let g = state[6]!;
  let h = state[7]!;
  for (let i = 0; i < 64; i++) {
    const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
    const ch = (e & f) ^ (~e & g);
    const t1 = (h + S1 + ch + K[i]! + w[i]!) | 0;
    const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
    const maj = (a & b) ^ (a & c) ^ (b & c);
    const t2 = (S0 + maj) | 0;
    h = g;
    g = f;
    f = e;
    e = (d + t1) | 0;
    d = c;
    c = b;
    b = a;
    a = (t1 + t2) | 0;
  }
  state[0] = (state[0]! + a) | 0;
  state[1] = (state[1]! + b) | 0;
  state[2] = (state[2]! + c) | 0;
  state[3] = (state[3]! + d) | 0;
  state[4] = (state[4]! + e) | 0;
  state[5] = (state[5]! + f) | 0;
  state[6] = (state[6]! + g) | 0;
  state[7] = (state[7]! + h) | 0;
}

/** `bytes` (a multiple of 4 long) as big-endian words. */
function words(bytes: Uint8Array): Uint32Array {
  const out = new Uint32Array(bytes.length / 4);
  for (let i = 0; i < out.length; i++) {
    out[i] = ((bytes[4 * i]! << 24) | (bytes[4 * i + 1]! << 16) | (bytes[4 * i + 2]! << 8) | bytes[4 * i + 3]!) >>> 0;
  }
  return out;
}

/** `tail` followed by SHA-256 padding for a message of `total` bytes, as whole blocks. */
function pad(tail: Uint8Array, total: number): Uint8Array {
  const blocks = tail.length + 9 <= 64 ? 1 : 2;
  const out = new Uint8Array(64 * blocks);
  out.set(tail);
  out[tail.length] = 0x80;
  const bits = total * 8;
  const view = new DataView(out.buffer);
  view.setUint32(out.length - 8, Math.floor(bits / 0x1_0000_0000));
  view.setUint32(out.length - 4, bits >>> 0);
  return out;
}

/** SHA-256 of `bytes`. */
export function sha256(bytes: Uint8Array): Uint8Array {
  const full = bytes.length - (bytes.length % 64);
  const state = new Uint32Array(H0);
  const w = new Uint32Array(64);
  const head = words(bytes.subarray(0, full));
  for (let o = 0; o < head.length; o += 16) compress(state, head, o, w);
  const tail = words(pad(bytes.subarray(full), bytes.length));
  for (let o = 0; o < tail.length; o += 16) compress(state, tail, o, w);
  const out = new Uint8Array(32);
  const view = new DataView(out.buffer);
  state.forEach((v, i) => view.setUint32(4 * i, v));
  return out;
}

/**
 * Hashes `prefix ‖ suffix` for many suffixes of one fixed length: the prefix's whole blocks are
 * compressed once.
 */
export class Midstate {
  private readonly mid: Uint32Array;
  private readonly tail: Uint8Array;
  private readonly at: number;
  private readonly tailWords: Uint32Array;
  private readonly state = new Uint32Array(8);
  private readonly w = new Uint32Array(64);

  constructor(prefix: Uint8Array, suffixLength: number) {
    const full = prefix.length - (prefix.length % 64);
    this.mid = new Uint32Array(H0);
    const head = words(prefix.subarray(0, full));
    for (let o = 0; o < head.length; o += 16) compress(this.mid, head, o, this.w);
    const rest = prefix.subarray(full);
    this.at = rest.length;
    const tail = new Uint8Array(rest.length + suffixLength);
    tail.set(rest);
    this.tail = pad(tail, prefix.length + suffixLength);
    this.tailWords = new Uint32Array(this.tail.length / 4);
  }

  /** The hash of `prefix ‖ suffix` as 8 words (valid until the next call). */
  hash(suffix: Uint8Array): Uint32Array {
    this.tail.set(suffix, this.at);
    const t = this.tail;
    const tw = this.tailWords;
    for (let i = 0; i < tw.length; i++) {
      tw[i] = ((t[4 * i]! << 24) | (t[4 * i + 1]! << 16) | (t[4 * i + 2]! << 8) | t[4 * i + 3]!) >>> 0;
    }
    this.state.set(this.mid);
    for (let o = 0; o < tw.length; o += 16) compress(this.state, tw, o, this.w);
    return this.state;
  }
}

/** Leading zero bits of a hash given as 8 big-endian words. */
export function leadingZeroBits(state: Uint32Array): number {
  let n = 0;
  for (const v of state) {
    if (v === 0) {
      n += 32;
    } else {
      return n + Math.clz32(v);
    }
  }
  return n;
}
