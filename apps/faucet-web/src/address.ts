// Address checks before anything is sent (SPEC [ADDR-1]): Bech32m (BIP 350) with the network's
// human-readable part, version 1 (P2PQH) or 2 (P2PQMS), a 32-byte program, zero padding, one
// case. The faucet checks the address again before it queues a claim.

import { textsFor, type Texts } from "./i18n/text";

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

/** Check `text` as an address of `network`; on success, its lowercase form. A refusal is a sentence in the
 * language of `x` (English by default): what is wrong, never only that something is. */
export function checkAddress(text: string, network: string, x: Texts = textsFor("en")): AddressCheck {
  const { t } = x;
  const fail = (error: string): AddressCheck => ({ ok: false, error });
  const raw = text.trim();
  if (raw === "") return fail(t("addr.empty"));
  if (raw.toLowerCase() !== raw && raw.toUpperCase() !== raw) {
    return fail(t("addr.mixed_case"));
  }
  const s = raw.toLowerCase();
  if (s.length > 90) return fail(t("addr.too_long"));
  const sep = s.lastIndexOf("1");
  if (sep < 1) return fail(t("addr.not_lataris"));
  const hrp = s.slice(0, sep);
  const want = HRP[network];
  if (hrp !== want) {
    const other = Object.entries(HRP).find(([, h]) => h === hrp)?.[0];
    // Networks as people know them: the public test network (identifier devnet) is testnet.
    const here = x.network(network);
    const prefix = x.iso(`${want}1`);
    return fail(
      other
        ? t("addr.other_network", { other: x.network(other), here, prefix })
        : t("addr.wrong_network", { here, prefix }),
    );
  }
  const data: number[] = [];
  for (const c of s.slice(sep + 1)) {
    const v = CHARSET.indexOf(c);
    if (v < 0) return fail(t("addr.bad_char", { char: x.iso(c) }));
    data.push(v);
  }
  if (data.length < 7) return fail(t("addr.too_short"));
  if (polymod([...hrpExpand(hrp), ...data]) !== BECH32M) {
    return fail(t("addr.checksum"));
  }
  const version = data[0]!;
  if (version !== 1 && version !== 2) return fail(t("addr.kind"));
  const program = fromFive(data.slice(1, -6));
  if (program === null || program.length !== 32) return fail(t("addr.length"));
  return { ok: true, address: s };
}
