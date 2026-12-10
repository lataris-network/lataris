// Address checks before anything is sent (SPEC [ADDR-1]): Bech32m (BIP 350) with the network's
// human-readable part, version 1 (P2PQH) or 2 (P2PQMS), a 32-byte program, zero padding, one
// case. The faucet checks the address again before it queues a claim.

import { networkName } from "@ltr/ui-kit";

/** Address prefixes (human-readable parts) by network. */
export const HRP: Record<string, string> = { main: "lt", devnet: "tlt", regtest: "rlt" };

const CHARSET = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
const BECH32M = 0x2bc830a3;
const GEN = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];

function polymod(values: number[]): number {
  let chk = 1;
  for (const v of values) {
    const top = chk >>> 25;
    chk = ((chk & 0x1ffffff) << 5) ^ v;
    for (let i = 0; i < 5; i++) {
      if ((top >>> i) & 1) chk ^= GEN[i]!;
    }
  }
  return chk >>> 0;
}

function hrpExpand(hrp: string): number[] {
  const out: number[] = [];
  for (const c of hrp) out.push(c.charCodeAt(0) >> 5);
  out.push(0);
  for (const c of hrp) out.push(c.charCodeAt(0) & 31);
  return out;
}

/** 5-bit groups to bytes; `null` when the padding is longer than 4 bits or not zero. */
function fromFive(data: number[]): number[] | null {
  let acc = 0;
  let bits = 0;
  const out: number[] = [];
  for (const v of data) {
    acc = (acc << 5) | v;
    bits += 5;
    while (bits >= 8) {
      bits -= 8;
      out.push((acc >> bits) & 0xff);
    }
    acc &= (1 << bits) - 1;
  }
  if (bits >= 5 || acc !== 0) return null;
  return out;
}

export type AddressCheck = { ok: true; address: string } | { ok: false; error: string };

/** Check `text` as an address of `network`; on success, its lowercase form. */
export function checkAddress(text: string, network: string): AddressCheck {
  const fail = (error: string): AddressCheck => ({ ok: false, error });
  const raw = text.trim();
  if (raw === "") return fail("Enter an address.");
  if (raw.toLowerCase() !== raw && raw.toUpperCase() !== raw) {
    return fail("The address mixes upper and lower case.");
  }
  const s = raw.toLowerCase();
  if (s.length > 90) return fail("This is too long to be an address.");
  const sep = s.lastIndexOf("1");
  if (sep < 1) return fail("This is not a Lataris address.");
  const hrp = s.slice(0, sep);
  const want = HRP[network];
  if (hrp !== want) {
    const other = Object.entries(HRP).find(([, h]) => h === hrp)?.[0];
    // Networks as people know them: the public test network (identifier devnet) is testnet.
    const here = networkName(network);
    return fail(
      other
        ? `This is a ${networkName(other)} address. This faucet pays ${here} addresses, which start with ${want}1.`
        : `This is not a ${here} address. Those start with ${want}1.`,
    );
  }
  const data: number[] = [];
  for (const c of s.slice(sep + 1)) {
    const v = CHARSET.indexOf(c);
    if (v < 0) return fail(`The address contains "${c}", which no address has.`);
    data.push(v);
  }
  if (data.length < 7) return fail("The address is too short.");
  if (polymod([...hrpExpand(hrp), ...data]) !== BECH32M) {
    return fail("The address has a typo: its checksum does not match.");
  }
  const version = data[0]!;
  if (version !== 1 && version !== 2) return fail("This kind of address cannot receive coins.");
  const program = fromFive(data.slice(1, -6));
  if (program === null || program.length !== 32) return fail("The address has the wrong length.");
  return { ok: true, address: s };
}
