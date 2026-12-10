// Display formatting. Amounts use integer (BigInt) arithmetic only: a coin is 10^8
// units, and no amount ever passes through a floating-point number.
//
// Digits are grouped in threes as ISO 80000 does, with a space and never a comma (`4 950`). In a string
// that space is a no-break space (U+00A0): the shipped faces have no thin space, and a group must never
// wrap away from its number. The <Amount> and <Digits> components draw the gap as spacing between spans
// instead, so copying gives the plain number. A number and its unit are joined by a no-break space too
// (`14 min`, `1.5 LTR`).

/** The unit's ticker: Lataris, LTR (ADR 0010). */
export const TICKER = "LTR";
/** Base units in one coin. */
export const UNITS_PER_COIN = 100_000_000n;
/** Decimal places of a coin. */
export const COIN_DECIMALS = 8;
/** The no-break space: between a number and its unit. */
export const NBSP = " ";
/**
 * Between groups of whole digits (`4 950`): a thin space, never a comma.
 * In a string the gap is a no-break space (the shipped faces have no thin space); <Amount> and
 * <Digits> draw it as spacing alone. This constant stays the one place the separator is named.
 * Decimals are never separated by it.
 */
export const GROUP_SEPARATOR: string = NBSP;

const MINUS = "−";

function toBigInt(units: number | bigint): bigint {
  if (typeof units === "bigint") return units;
  if (!Number.isSafeInteger(units)) throw new RangeError(`not a whole number of units: ${units}`);
  return BigInt(units);
}

/** The groups of an integer's digits, from the left: `"1234567"` → `["1", "234", "567"]`. */
export function digitGroups(digits: string): string[] {
  const head = digits.length % 3 || 3;
  const out = [digits.slice(0, head)];
  for (let i = head; i < digits.length; i += 3) out.push(digits.slice(i, i + 3));
  return out;
}

/**
 * Whether decimals are drawn in groups of three from the point (`50.000 029 10`) or as one run
 * (`50.00002910`): in threes, like GROUP_SEPARATOR's groups. This stays the one place it is set.
 * Strings never group decimals.
 */
export const GROUP_DECIMALS: boolean = true;

/** The groups of a fraction's digits, from the point: `"00015711"` → `["000", "157", "11"]`
 * (one group when GROUP_DECIMALS is off). */
export function fractionGroups(digits: string): string[] {
  if (!GROUP_DECIMALS) return digits ? [digits] : [];
  const out: string[] = [];
  for (let i = 0; i < digits.length; i += 3) out.push(digits.slice(i, i + 3));
  return out;
}

/** `"1234567"` → `"1 234 567"` (no-break spaces; another separator may be given). */
export function groupDigits(digits: string, separator: string = GROUP_SEPARATOR): string {
  return digitGroups(digits).join(separator);
}

/** Whole numbers, grouped: `1234567` → `"1 234 567"`, `-5` → `"−5"`. */
export function formatNumber(n: number | bigint): string {
  const b = toBigInt(n);
  return (b < 0n ? MINUS : "") + groupDigits((b < 0n ? -b : b).toString());
}

/** An amount taken apart for display: what <Amount> and <Figure> draw. */
export interface AmountParts {
  /** `"−"` for a negative amount, `"+"` for a positive one when signed, else `""`. */
  sign: "" | "+" | "−";
  /** The whole coins in groups of three: `["4", "950"]`. */
  whole: string[];
  /** The decimals in groups of three from the point: `["000", "157", "11"]`; empty for none. */
  fraction: string[];
  /** The plain number, as copying gives it: `"4950.00015711"`, `"-0.5"`. */
  plain: string;
}

/**
 * Base units taken apart for display. `decimals: "ledger"` keeps all 8 places so columns align;
 * `"prose"` (the default) drops trailing zeros (`12.5`), keeping at least `minDecimals`.
 */
export function amountParts(
  units: number | bigint,
  { decimals = "prose", signed = false, minDecimals = 0 }: { decimals?: "ledger" | "prose"; signed?: boolean; minDecimals?: number } = {},
): AmountParts {
  const u = toBigInt(units);
  const abs = u < 0n ? -u : u;
  const whole = (abs / UNITS_PER_COIN).toString();
  let frac = (abs % UNITS_PER_COIN).toString().padStart(COIN_DECIMALS, "0");
  if (decimals === "prose") {
    frac = frac.replace(/0+$/, "");
    while (frac.length < Math.min(minDecimals, COIN_DECIMALS)) frac += "0";
  }
  const sign = u < 0n ? MINUS : signed && u > 0n ? "+" : "";
  return {
    sign,
    whole: digitGroups(whole),
    fraction: fractionGroups(frac),
    plain: (u < 0n ? "-" : "") + whole + (frac ? `.${frac}` : ""),
  };
}

/**
 * Base units as coins, exactly, for text: `150000000` → `"1.5"`, `1` → `"0.00000001"`,
 * `495000015711` → `"4 950.00015711"`. Whole coins are grouped; the decimals are not, because in a
 * string the only gap available is a full space, which would read as separate numbers. `minDecimals`
 * pads the fraction (`"50.00"`).
 */
export function formatCoins(units: number | bigint, minDecimals = 0): string {
  const p = amountParts(units, { minDecimals });
  return p.sign + p.whole.join(GROUP_SEPARATOR) + (p.fraction.length ? `.${p.fraction.join("")}` : "");
}

/** Coins with the ticker: `"1.5 LTR"`. */
export function formatAmount(units: number | bigint): string {
  return `${formatCoins(units)}${NBSP}${TICKER}`;
}

/** A signed change: `"+1.5"`, `"−0.25"`, `"0"`. */
export function formatDelta(units: number | bigint): string {
  const u = toBigInt(units);
  return u > 0n ? `+${formatCoins(u)}` : formatCoins(u);
}

/** Fee rate given in thousandths of a unit per vbyte: `12345` → `"12.345 unit/vB"`. */
export function formatFeeRate(milliUnitsPerVbyte: number): string {
  const m = toBigInt(milliUnitsPerVbyte);
  const frac = (m % 1000n).toString().padStart(3, "0").replace(/0+$/, "");
  return `${groupDigits((m / 1000n).toString())}${frac ? `.${frac}` : ""}${NBSP}unit/vB`;
}

const SI = ["", "k", "M", "G", "T", "P", "E"];

/**
 * A quantity with an SI prefix and three significant figures: `1234567` → `"1.23 M"`, `204e12` →
 * `"204 T"`. Below 1 000 a whole number stays whole (`"812 B"`) unless `exact3` asks for three
 * figures there too (`"11.0 H/s"`).
 */
export function formatSI(n: number, unit: string, { exact3 = false }: { exact3?: boolean } = {}): string {
  if (!Number.isFinite(n)) return `—${NBSP}${unit}`;
  if (n === 0) return `0${NBSP}${unit}`;
  let i = 0;
  let v = Math.abs(n);
  while (v >= 1000 && i < SI.length - 1) {
    v /= 1000;
    i += 1;
  }
  // 999.6 k rounds to 1 000 k: carry to the next prefix.
  if (Number(v.toPrecision(3)) >= 1000 && i < SI.length - 1) {
    v /= 1000;
    i += 1;
  }
  const sign = n < 0 ? MINUS : "";
  let text: string;
  if (i === 0 && !exact3 && Number.isInteger(v)) text = String(v);
  else if (v >= 1000) text = groupDigits(Math.round(v).toString());
  else text = trimExponent(v.toPrecision(3));
  return `${sign}${text}${NBSP}${SI[i]}${unit}`;
}

/** `toPrecision` writes `"1.00e-7"` for tiny values; spell those out with three figures. */
function trimExponent(s: string): string {
  if (!s.includes("e")) return s;
  const n = Number(s);
  const places = Math.max(0, 2 - Math.floor(Math.log10(Math.abs(n))));
  return n.toFixed(Math.min(places, 20));
}

/** Hashes per second, three significant figures: `"11.0 H/s"`, `"18.6 MH/s"`, `"204 TH/s"`. */
export function formatHashrate(hashesPerSecond: number): string {
  return formatSI(hashesPerSecond, "H/s", { exact3: true });
}

/** Bytes: `"1.25 kB"`, `"812 B"`. */
export function formatBytes(bytes: number): string {
  return formatSI(bytes, "B");
}

/** A Unix time, exact to the second: `"2026-12-05 21:20:40 UTC"`. For detail views and titles. */
export function formatTime(unixSeconds: number): string {
  return `${new Date(unixSeconds * 1000).toISOString().slice(0, 19).replace("T", " ")} UTC`;
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** A date and minute, in UTC: `"7 Dec 2026, 16:42 UTC"`. */
export function formatDate(unixSeconds: number): string {
  const d = new Date(unixSeconds * 1000);
  const hh = String(d.getUTCHours()).padStart(2, "0");
  const mm = String(d.getUTCMinutes()).padStart(2, "0");
  return `${d.getUTCDate()}${NBSP}${MONTHS[d.getUTCMonth()]}${NBSP}${d.getUTCFullYear()}, ${hh}:${mm}${NBSP}UTC`;
}

/** How long ago: `"just now"`, `"42 s ago"`, `"3 min ago"`, `"5 h ago"`, `"2 d ago"`. */
export function formatAge(unixSeconds: number, nowSeconds: number = Date.now() / 1000): string {
  const s = Math.floor(nowSeconds - unixSeconds);
  if (s < 5) return s < -60 ? "in the future" : "just now";
  if (s < 60) return `${s}${NBSP}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}${NBSP}min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}${NBSP}h ago`;
  return `${formatNumber(Math.floor(s / 86400))}${NBSP}d ago`;
}

/** When: relative under 24 hours (`"3 min ago"`), then the date
 * (`"7 Dec 2026, 16:42 UTC"`). */
export function formatWhen(unixSeconds: number, nowSeconds: number = Date.now() / 1000): string {
  const s = nowSeconds - unixSeconds;
  return s < 86400 && s >= -60 ? formatAge(unixSeconds, nowSeconds) : formatDate(unixSeconds);
}

/** A block interval in seconds with one decimal: `"61.3 s"`, `"−4.0 s"`. */
export function formatInterval(seconds: number): string {
  return `${seconds < 0 ? MINUS : ""}${Math.abs(seconds).toFixed(1)}${NBSP}s`;
}

/** How much network work confirms a payment, as time at the current rate: `"Confirmed by 14 min of
 * network work"`. Never "final" from a block count (R-02). */
export function formatConfirmedBy(workSeconds: number): string {
  const s = Math.max(0, Math.floor(workSeconds));
  let span: string;
  if (s < 120) span = `${s}${NBSP}s`;
  else if (s < 2 * 3600) span = `${Math.floor(s / 60)}${NBSP}min`;
  else if (s < 2 * 86400) span = `${Math.floor(s / 3600)}${NBSP}h`;
  else span = `${formatNumber(Math.floor(s / 86400))}${NBSP}d`;
  return `Confirmed by ${span} of network work`;
}

/** log2 of a count of hashes (a number, a bigint or a decimal string), to one decimal: `16777216` →
 * `24`, `"18446744073709551616"` → `64`. */
export function workExponent(hashes: number | bigint | string): number {
  let b: bigint;
  if (typeof hashes === "bigint") b = hashes;
  else if (typeof hashes === "string") b = /^\d+$/.test(hashes) ? BigInt(hashes) : 0n;
  else b = BigInt(Math.max(0, Math.floor(hashes)));
  if (b <= 0n) return 0;
  const bits = b.toString(2).length;
  const shift = Math.max(0, bits - 53);
  const log2 = shift + Math.log2(Number(b >> BigInt(shift)));
  return Math.round(log2 * 10) / 10;
}

const SUPERSCRIPT = ["⁰", "¹", "²", "³", "⁴", "⁵", "⁶", "⁷", "⁸", "⁹"];

/** `24.1` → `"²⁴·¹"`: an exponent in superscript figures, the point set as a raised dot. */
export function superscript(exponent: number): string {
  return exponent
    .toFixed(1)
    .replace(/\.0$/, "")
    .split("")
    .map((c) => (c === "." ? "·" : (SUPERSCRIPT[Number(c)] ?? c)))
    .join("");
}

/**
 * Difficulty as work a person can read: `"≈ 2²⁴·¹ hashes per block"`, and with
 * `sinceGenesis` the change since the first block: `"≈ 2²⁴·¹ hashes per block (× 1.00 since genesis)"`.
 * The raw value belongs in the detail view.
 */
export function formatWork(hashesPerBlock: number | bigint | string, sinceGenesis?: number): string {
  const text = `≈${NBSP}2${superscript(workExponent(hashesPerBlock))} hashes per block`;
  return sinceGenesis === undefined ? text : `${text} (×${NBSP}${sinceGenesis.toFixed(2)} since genesis)`;
}

/** `"0000000a11fa…6c7"`-style shortening that keeps both ends, without spaces (for tight places). */
export function shortHash(hash: string, keep = 8): string {
  return hash.length <= keep * 2 + 1 ? hash : `${hash.slice(0, keep)}…${hash.slice(-keep)}`;
}

/** A hash elided in the middle: `"7b4d2f06 … 91c3e0a8"` (8 + 8). */
export function elideHash(hash: string, keep = 8): string {
  return hash.length <= keep * 2 + 3 ? hash : `${hash.slice(0, keep)}${NBSP}…${NBSP}${hash.slice(-keep)}`;
}

/** A hash or address in groups, for the full form that wraps between groups: 8 for hashes, 4 for
 * addresses a person reads aloud. */
export function hashGroups(hash: string, size = 8): string[] {
  const out: string[] = [];
  for (let i = 0; i < hash.length; i += size) out.push(hash.slice(i, i + size));
  return out;
}

/** The word joiner (U+2060): forbids a line break where it stands and draws nothing. */
export const WORD_JOINER = "⁠";

/**
 * A range kept on one line, with an en dash: `formatRange(1, 5)` → `"1–5"`,
 * `formatRange(35, 59, "min")` → `"35–59 min"`. Word joiners on both sides of the dash stop a break
 * there ("(1–" / "5)"); the unit is joined by a no-break space. Numbers are grouped as formatNumber groups
 * them; strings are kept as written. In JSX, a `<span className="nowrap">` around the range does the same
 * for ranges in words ("35 to 59").
 */
export function formatRange(from: number | bigint | string, to: number | bigint | string, unit?: string): string {
  const shown = (v: number | bigint | string) => (typeof v === "string" ? v : formatNumber(v));
  return `${shown(from)}${WORD_JOINER}–${WORD_JOINER}${shown(to)}${unit ? `${NBSP}${unit}` : ""}`;
}

/**
 * The name a person sees for a network, from the identifier the services give (`main`, `devnet`,
 * `regtest`). The public test network's identifier is `devnet`, and every page calls it "Testnet"; the
 * identifier itself stays in folders, files, ports, API answers and links. Another name is shown with a
 * capital letter.
 */
export function networkLabel(network: string): string {
  switch (network) {
    case "main":
    case "mainnet":
      return "Main";
    case "devnet":
    case "testnet":
      return "Testnet";
    case "regtest":
      return "Regtest";
    default:
      return network.charAt(0).toUpperCase() + network.slice(1);
  }
}

/** {@link networkLabel} in running text, lower case: "this wallet is on testnet", "a regtest address". */
export function networkName(network: string): string {
  return networkLabel(network).toLowerCase();
}

/** A service's message (an error, a reason) as a page shows it: the public test network's identifier,
 * devnet, written as people know the network, testnet ("address is for main, expected testnet"). */
export function withNetworkNames(message: string): string {
  return message.replace(/\bdevnet\b/g, "testnet");
}
