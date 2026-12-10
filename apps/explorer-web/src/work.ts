// Difficulty as work a person can read: the expected number of hashes to find a block
// at a block's target, from its compact `bits`, exactly (BigInt), as consensus counts chain work:
// 2^256 / (target + 1).

/** The target a compact `bits` value (hex, as the API sends it: `"1e00ffff"`) encodes; null if invalid. */
export function targetFromBits(bits: string): bigint | null {
  if (!/^[0-9a-fA-F]{1,8}$/.test(bits)) return null;
  const n = parseInt(bits, 16);
  const exponent = n >>> 24;
  const mantissa = BigInt(n & 0x007f_ffff);
  if (n & 0x0080_0000 || mantissa === 0n) return null; // negative or zero
  return exponent <= 3 ? mantissa >> BigInt(8 * (3 - exponent)) : mantissa << BigInt(8 * (exponent - 3));
}

/** Expected hashes per block at `bits` (2^256 / (target + 1)); null if `bits` is invalid. */
export function hashesPerBlock(bits: string): bigint | null {
  const target = targetFromBits(bits);
  return target === null ? null : (1n << 256n) / (target + 1n);
}
