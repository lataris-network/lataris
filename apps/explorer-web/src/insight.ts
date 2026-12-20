// Formatting for the insight pages. The API sends big numbers (hashes, chain work) as decimal
// strings and rates as decimals with three places; these keep them exact for display. Each function takes the
// language's texts last (English when left out).

import { groupDigits, NBSP } from "@ltr/ui-kit";
import { EN, type Texts } from "./i18n/text";

const MINUS = "−";

/** `"1234567"` → `"1 234 567 hashes"` (exact, any size), in the language's plural. */
export function formatHashes(decimal: string, x: Texts = EN): string {
  const digits = /^\d+$/.test(decimal) ? decimal.replace(/^0+(?=\d)/, "") : "0";
  // The plural of a whole number depends on its last digits only.
  const last = Number(BigInt(digits) % 1_000_000n);
  return x.t("hashes", { count: last, n: groupDigits(digits) });
}

/** A decimal with three places, trailing zeros dropped: `"12.500"` → `"12.5"`, `"3.000"` → `"3"`. */
export function trimDecimal(decimal: string, x: Texts = EN): string {
  const [whole = "0", frac = ""] = decimal.split(".");
  const f = frac.replace(/0+$/, "");
  return x.dec(groupDigits(whole) + (f ? `.${f}` : ""));
}

/** A share the API writes as a fraction with three places (`"0.453"`, of one) as a per cent without its sign
 * (`"45.3"`): the digits move one place, so nothing is rounded again. Anything else is `"—"`. */
export function sharePercent(share: string, x: Texts = EN): string {
  const m = /^(\d+)\.(\d{3})$/.exec(share);
  if (!m) return "—";
  // Thousandths of one are tenths of a per cent.
  const tenths = BigInt(`${m[1]}${m[2]}`);
  const whole = tenths / 10n;
  const rest = tenths % 10n;
  return x.dec(rest === 0n ? String(whole) : `${whole}.${rest}`);
}

/** Hashes per second from a three-place decimal: exact below 1,000 H/s, then with SI prefixes. */
export function formatRate(decimal: string, x: Texts = EN): string {
  const whole = decimal.split(".")[0] ?? "0";
  if (whole.length > 3) return x.si(Number(whole), "H/s", true);
  return `${trimDecimal(decimal, x)}${NBSP}H/s`;
}

/** An axis tick: three significant digits, so close ticks never read the same (`0.0005`, `1.5`, `2,500`). */
export function formatTick(v: number, x: Texts = EN): string {
  if (v === 0 || !Number.isFinite(v)) return "0";
  if (Math.abs(v) >= 1000) return groupDigits(String(Math.round(v)));
  return x.dec(String(Number(v.toPrecision(3))));
}

/** A duration in whole seconds: `"45 s"`, `"30 min"`, `"5.2 h"`, `"3.1 d"` (rounded down). */
export function formatDuration(seconds: number, x: Texts = EN): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 120) return x.unit("s", String(s));
  if (s < 2 * 3600) return x.unit("min", String(Math.floor(s / 60)));
  if (s < 2 * 86400) return x.unit("h", x.dec(`${Math.floor(s / 3600)}.${Math.floor((s % 3600) / 360)}`));
  return x.unit("d", x.dec(`${groupDigits(String(Math.floor(s / 86400)))}.${Math.floor((s % 86400) / 8640)}`));
}

/** A signed whole number of seconds: `"−100 s"`, `"600 s"`. */
export function formatSeconds(seconds: number, x: Texts = EN): string {
  return x.unit("s", `${seconds < 0 ? MINUS : ""}${groupDigits(String(Math.abs(seconds)))}`);
}

/** An interval bucket's range in seconds: `"0 s or less"`, `"1–15 s"`, `"over 240 s"`. */
export function intervalRange(min: number | null, max: number | null, x: Texts = EN): string {
  if (min === null) return x.t("range.or_less", { value: formatSeconds(max ?? 0, x) });
  if (max === null) return x.t("range.over", { value: formatSeconds(min - 1, x) });
  return `${groupDigits(String(min))}–${formatSeconds(max, x)}`;
}

/** The output type names the explorer shows. */
export function outputTypeName(type: string, version: number | null, x: Texts = EN): string {
  switch (type) {
    case "p2pqh":
      return x.t("type.p2pqh");
    case "p2pqms":
      return x.t("type.p2pqms");
    case "p2slh":
      return x.t("type.p2slh");
    case "p2hyb":
      return x.t("type.p2hyb");
    case "data":
      return x.t("type.data");
    case "malformed":
      return x.t("type.malformed");
    default:
      return x.t("type.reserved", { version: `0x${(version ?? 0).toString(16).padStart(2, "0")}` });
  }
}

/** A range of reorganisation depths: `"1 block"`, `"4–6 blocks"`, `"101 or more blocks"`. */
export function depthRange(min: number, max: number | null, x: Texts = EN): string {
  if (max === null) return x.t("range.or_more_blocks", { n: groupDigits(String(min)), count: min });
  if (min === max) return x.n("blocks", min);
  return x.t("range.blocks", { from: groupDigits(String(min)), to: groupDigits(String(max)), count: max });
}

/** `1` → `"1st"`, `2` → `"2nd"`, `11` → `"11th"`, `23` → `"23rd"`; other languages write it as their catalogue says. */
export function ordinal(n: number, x: Texts = EN): string {
  const shown = groupDigits(String(n));
  if (x.locale !== "en") return x.t(n === 1 ? "ord.1" : "ord.n", { n: shown });
  const teen = n % 100 >= 11 && n % 100 <= 13;
  return x.t(teen ? "ord.n" : n % 10 === 1 ? "ord.1" : n % 10 === 2 ? "ord.2" : n % 10 === 3 ? "ord.3" : "ord.n", { n: shown });
}

/** A day from Unix seconds, in UTC: `"2031-04-07"`. For estimated dates, where the time of day would be noise. */
export function formatDay(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toISOString().slice(0, 10);
}
