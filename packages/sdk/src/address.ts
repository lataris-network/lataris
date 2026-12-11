// Bech32m addresses (SPEC [ADDR-1], BIP350), checked in full: checksum and its variant, case,
// prefix, version, program length and padding. The same rules as `Address::parse_active` in
// crates/ltr-primitives/src/address.rs.
//
// Savings addresses (ADR 0020): versions 3 (P2SLH, `lt1r…`) and 4 (hybrid, `lt1y…`) are accepted
// only when the caller says they are active on the address's network (`activeVersions`). This
// SDK knows no chain state: read the activation from a node, or pass them only on a network
// that activates them at genesis (regtest today). By default they are refused.
//
// Version 5 (a policy tree, `p2pt`, ADR 0019, [PT-TREE]) is opt-in in the same way: it has an
// address only where the caller says it is active (`activeVersions` naming 5); otherwise it is an
// unsupported version (reason `version`), as in the Rust decoder (crates/ltr-primitives).

import { AddressError } from "./errors.js";
import { HRP, type Network, NETWORKS } from "./network.js";

/**
 * What an address pays to: one ML-DSA-65 key (version 1), an M-of-N policy (version 2), and,
 * only where savings outputs are active, one SLH-DSA key (version 3) or a hybrid ML-DSA-65 and
 * SLH-DSA pair (version 4), and, only where policy trees are active, the root of a policy tree
 * (version 5, `p2pt`).
 */
export type AddressKind = "p2pqh" | "p2pqms" | "p2slh" | "p2hyb" | "p2pt";

/** Options of `parseAddress` and `isValidAddress`. */
export interface AddressOptions {
  /**
   * The versions the caller says are active on the address's network: the savings versions (3
   * and/or 4) and the policy tree (5). Versions 1 and 2 are always accepted and may be listed;
   * any other value is refused. Default: none, so savings addresses are refused (reason
   * `inactive`) and version 5 is an unsupported version (reason `version`).
   */
  activeVersions?: readonly number[];
}

/** A valid address. */
export interface ParsedAddress {
  /** The address in its canonical (lowercase) form. */
  address: string;
  network: Network;
  kind: AddressKind;
  /** The 32-byte program. */
  program: Uint8Array;
}

const CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const GENERATOR = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3] as const;
const BECH32_CONST = 1;
const BECH32M_CONST = 0x2bc830a3;
/** The longest segwit-style string BIP173 allows. */
const MAX_LENGTH = 90;
const VERSION: Readonly<Record<AddressKind, number>> = { p2pqh: 1, p2pqms: 2, p2slh: 3, p2hyb: 4, p2pt: 5 };
/** Versions with an address only where savings outputs are active (ADR 0020). */
const SAVINGS_VERSIONS: readonly number[] = [3, 4];
/** The policy tree: an address only where the caller says policy trees are active (ADR 0019). */
const POLICY_TREE_VERSION = 5;

/** The opt-in versions (3, 4 and 5) `options` names, refusing a list that names any other. */
function activeVersionsOf(options: AddressOptions | undefined): ReadonlySet<number> {
  const list = options?.activeVersions ?? [];
  for (const v of list) {
    if (v !== 1 && v !== 2 && !SAVINGS_VERSIONS.includes(v) && v !== POLICY_TREE_VERSION) {
      throw new AddressError("version", `activeVersions may name only versions 3, 4 and 5, not ${String(v)}`);
    }
  }
  return new Set(list.filter((v) => v >= 3));
}

function polymod(values: readonly number[]): number {
  let chk = 1;
  for (const v of values) {
    const top = chk >>> 25;
    chk = (((chk & 0x1ffffff) << 5) ^ v) >>> 0;
    GENERATOR.forEach((g, i) => {
      if ((top >>> i) & 1) chk = (chk ^ g) >>> 0;
    });
  }
  return chk;
}

function hrpExpand(hrp: string): number[] {
  const codes = [...hrp].map((c) => c.charCodeAt(0));
  return [...codes.map((c) => c >> 5), 0, ...codes.map((c) => c & 31)];
}

function checksum(hrp: string, data: readonly number[]): number[] {
  const pm = polymod([...hrpExpand(hrp), ...data, 0, 0, 0, 0, 0, 0]) ^ BECH32M_CONST;
  return [0, 1, 2, 3, 4, 5].map((i) => (pm >>> (5 * (5 - i))) & 31);
}

/** 8-bit bytes as 5-bit groups, the last padded with zero bits. */
function toFive(bytes: Uint8Array): number[] {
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

/** 5-bit groups as bytes; `null` when the padding is longer than 4 bits or not zero. */
function toEight(groups: readonly number[]): { bytes: Uint8Array } | { padding: true } {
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
  if (bits >= 5 || ((acc << (8 - bits)) & 0xff) !== 0) return { padding: true };
  return { bytes: Uint8Array.from(out) };
}

function networkOfHrp(hrp: string): Network | undefined {
  return NETWORKS.find((n) => HRP[n] === hrp);
}

/**
 * Parse an address and, when `network` is given, require it to be for that network. Upper-case
 * addresses (as QR codes carry them) are accepted; mixed case is not. Throws `AddressError`.
 * The text is taken as it is: surrounding spaces make it invalid. Savings addresses (versions 3
 * and 4) only with `options.activeVersions` naming them; otherwise reason `inactive`.
 */
export function parseAddress(text: string, network?: Network, options?: AddressOptions): ParsedAddress {
  const active = activeVersionsOf(options);
  if (typeof text !== "string" || text.length === 0) throw new AddressError("encoding", "no address given");
  if (text.length > MAX_LENGTH) throw new AddressError("encoding", "too long to be an address");
  for (const c of text) {
    const code = c.charCodeAt(0);
    if (c.length !== 1 || code < 33 || code > 126) {
      throw new AddressError("encoding", "an address holds only letters and digits");
    }
  }
  const lower = text.toLowerCase();
  if (text !== lower && text !== text.toUpperCase()) {
    throw new AddressError("case", "an address is all lowercase or all uppercase, never mixed");
  }
  const sep = lower.lastIndexOf("1");
  if (sep < 1 || lower.length - sep - 1 < 6) {
    throw new AddressError("encoding", "not a bech32m address (no separator or too short)");
  }
  const hrp = lower.slice(0, sep);
  const data: number[] = [];
  for (const c of lower.slice(sep + 1)) {
    const v = CHARSET.indexOf(c);
    if (v < 0) throw new AddressError("encoding", `the character ${JSON.stringify(c)} is not used in addresses`);
    data.push(v);
  }
  const pm = polymod([...hrpExpand(hrp), ...data]);
  if (pm === BECH32_CONST) {
    throw new AddressError("variant", "the address has a plain Bech32 checksum; Lataris addresses use Bech32m");
  }
  if (pm !== BECH32M_CONST) throw new AddressError("checksum", "the address checksum is wrong (a typo?)");
  const payload = data.slice(0, -6);
  const version = payload[0];
  const kind = (Object.keys(VERSION) as AddressKind[]).find((k) => VERSION[k] === version);
  if (kind === undefined) {
    throw new AddressError("version", `unsupported address version ${String(version ?? "(none)")}`);
  }
  if (VERSION[kind] === POLICY_TREE_VERSION && !active.has(POLICY_TREE_VERSION)) {
    throw new AddressError("version", `unsupported address version ${POLICY_TREE_VERSION}`);
  }
  if (SAVINGS_VERSIONS.includes(VERSION[kind]) && !active.has(VERSION[kind])) {
    throw new AddressError(
      "inactive",
      `savings address (version ${VERSION[kind]}) refused: accepted only where savings outputs are active, when the caller says so (activeVersions)`,
    );
  }
  const program = toEight(payload.slice(1));
  if ("padding" in program) throw new AddressError("padding", "the address has invalid padding");
  if (program.bytes.length !== 32) {
    throw new AddressError("length", `the address program must be 32 bytes, got ${program.bytes.length}`);
  }
  const found = networkOfHrp(hrp);
  if (found === undefined) throw new AddressError("prefix", `unknown address prefix ${JSON.stringify(hrp)}`);
  if (network !== undefined && found !== network) {
    throw new AddressError("network", `address is for ${found}, expected ${network}`, { expected: network, found });
  }
  return { address: lower, network: found, kind, program: program.bytes };
}

/** True when `text` is a valid address for `network` (savings addresses: see `parseAddress`). */
export function isValidAddress(text: string, network: Network, options?: AddressOptions): boolean {
  try {
    parseAddress(text, network, options);
    return true;
  } catch {
    return false;
  }
}

/**
 * The address of a 32-byte program. For a savings kind (`p2slh`, `p2hyb`) hand the result out
 * only where savings outputs are active (ADR 0020), and a policy tree (`p2pt`) only where policy
 * trees are (ADR 0019).
 */
export function encodeAddress(network: Network, kind: AddressKind, program: Uint8Array): string {
  if (program.length !== 32) throw new AddressError("length", `the program must be 32 bytes, got ${program.length}`);
  const hrp = HRP[network];
  const data = [VERSION[kind], ...toFive(program)];
  return `${hrp}1${[...data, ...checksum(hrp, data)].map((d) => CHARSET.charAt(d)).join("")}`;
}
