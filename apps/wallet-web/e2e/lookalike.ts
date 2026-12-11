// A look-alike address for the e2e test: another valid address with the same first four and last four
// characters after the network prefix (src/lookalike.ts) as a given one. The checksum cannot be set by
// hand, so the middle of the program is ground until the last four characters agree (about a million
// tries, a second or two): the very work an attacker doing this to a real address would do.

const CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GENERATOR = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
const BECH32M = 0x2bc830a3;

function polymod(values: number[]): number {
  let chk = 1;
  for (const v of values) {
    const top = chk >>> 25;
    chk = (((chk & 0x1ffffff) << 5) ^ v) >>> 0;
    for (let i = 0; i < 5; i++) if ((top >>> i) & 1) chk = (chk ^ (GENERATOR[i] ?? 0)) >>> 0;
  }
  return chk;
}

const hrpExpand = (hrp: string) => [...[...hrp].map((c) => c.charCodeAt(0) >> 5), 0, ...[...hrp].map((c) => c.charCodeAt(0) & 31)];

function toFive(bytes: number[]): number[] {
  const out: number[] = [];
  let acc = 0;
  let bits = 0;
  for (const b of bytes) {
    acc = ((acc << 8) | b) & 0xfff;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out.push((acc >> bits) & 31);
    }
  }
  if (bits > 0) out.push((acc << (5 - bits)) & 31);
  return out;
}

function toEight(groups: number[]): number[] {
  const out: number[] = [];
  let acc = 0;
  let bits = 0;
  for (const g of groups) {
    acc = ((acc << 5) | g) & 0x1fff;
    bits += 5;
    while (bits >= 8) {
      bits -= 8;
      out.push((acc >> bits) & 0xff);
    }
  }
  return out;
}

function checksum(hrp: string, data: number[]): number[] {
  const pm = polymod([...hrpExpand(hrp), ...data, 0, 0, 0, 0, 0, 0]) ^ BECH32M;
  return [0, 1, 2, 3, 4, 5].map((i) => (pm >>> (5 * (5 - i))) & 31);
}

function decode(address: string): { hrp: string; version: number; program: number[] } {
  const a = address.toLowerCase();
  const sep = a.lastIndexOf("1");
  const data = [...a.slice(sep + 1)].map((c) => CHARSET.indexOf(c));
  return { hrp: a.slice(0, sep), version: data[0] ?? 0, program: toEight(data.slice(1, -6)) };
}

function encode(hrp: string, version: number, program: number[]): string {
  const data = [version, ...toFive(program)];
  return `${hrp}1${[...data, ...checksum(hrp, data)].map((d) => CHARSET.charAt(d)).join("")}`;
}

/** The characters compared at each end, after the prefix (EDGE in src/lookalike.ts). */
const EDGE = 4;

/** An address that is not `known` but starts and ends like it. */
export function lookalikeOf(known: string): string {
  const { hrp, version, program } = decode(known);
  const tail = known.toLowerCase().slice(-EDGE);
  const base = program.slice(0, 28);
  for (let n = 1; n < 1 << 26; n++) {
    const candidate = encode(hrp, version, [...base, (n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255]);
    if (candidate.endsWith(tail) && candidate !== known.toLowerCase()) return candidate;
  }
  throw new Error("no look-alike found");
}
