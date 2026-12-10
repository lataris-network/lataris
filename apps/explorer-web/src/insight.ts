// Formatting for the insight pages. The API sends big numbers (hashes, chain work) as decimal
// strings and rates as decimals with three places; these keep them exact for display.

import { formatHashrate, groupDigits } from "@ltr/ui-kit";

const MINUS = "−";

/** `"1234567"` → `"1,234,567 hashes"` (exact, any size). */
export function formatHashes(decimal: string): string {
  const digits = /^\d+$/.test(decimal) ? decimal.replace(/^0+(?=\d)/, "") : "0";
  return `${groupDigits(digits)} ${digits === "1" ? "hash" : "hashes"}`;
}

/** A decimal with three places, trailing zeros dropped: `"12.500"` → `"12.5"`, `"3.000"` → `"3"`. */
export function trimDecimal(decimal: string): string {
  const [whole = "0", frac = ""] = decimal.split(".");
  const f = frac.replace(/0+$/, "");
  return groupDigits(whole) + (f ? `.${f}` : "");
}

/** Hashes per second from a three-place decimal: exact below 1,000 H/s, then with SI prefixes. */
export function formatRate(decimal: string): string {
  const whole = decimal.split(".")[0] ?? "0";
  if (whole.length > 3) return formatHashrate(Number(whole));
  return `${trimDecimal(decimal)} H/s`;
}

/** An axis tick: three significant digits, so close ticks never read the same (`0.0005`, `1.5`, `2,500`). */
export function formatTick(v: number): string {
  if (v === 0 || !Number.isFinite(v)) return "0";
  if (Math.abs(v) >= 1000) return groupDigits(String(Math.round(v)));
  return String(Number(v.toPrecision(3)));
}

/** A duration in whole seconds: `"45 s"`, `"30 min"`, `"5.2 h"`, `"3.1 d"` (rounded down). */
export function formatDuration(seconds: number): string {
  const s = Math.max(0, Math.floor(seconds));
  if (s < 120) return `${s} s`;
  if (s < 2 * 3600) return `${Math.floor(s / 60)} min`;
  if (s < 2 * 86400) return `${Math.floor(s / 3600)}.${Math.floor((s % 3600) / 360)} h`;
  return `${groupDigits(String(Math.floor(s / 86400)))}.${Math.floor((s % 86400) / 8640)} d`;
}

/** A signed whole number of seconds: `"−100 s"`, `"600 s"`. */
export function formatSeconds(seconds: number): string {
  return `${seconds < 0 ? MINUS : ""}${groupDigits(String(Math.abs(seconds)))} s`;
}

/** An interval bucket's range in seconds: `"0 s or less"`, `"1–15 s"`, `"over 240 s"`. */
export function intervalRange(min: number | null, max: number | null): string {
  if (min === null) return `${formatSeconds(max ?? 0)} or less`;
  if (max === null) return `over ${formatSeconds(min - 1)}`;
  return `${groupDigits(String(min))}–${formatSeconds(max)}`;
}

/** The output type names the explorer shows. */
export function outputTypeName(type: string, version: number | null): string {
  switch (type) {
    case "p2pqh":
      return "P2PQH (one key)";
    case "p2pqms":
      return "P2PQMS (multisig)";
    case "p2slh":
      return "P2SLH (one SLH-DSA key)";
    case "p2hyb":
      return "Hybrid (ML-DSA-65 and SLH-DSA keys)";
    case "data":
      return "Data carrier";
    case "malformed":
      return "Malformed";
    default:
      return `Reserved version 0x${(version ?? 0).toString(16).padStart(2, "0")}`;
  }
}

/** A range of reorganisation depths: `"1 block"`, `"4–6 blocks"`, `"101 or more blocks"`. */
export function depthRange(min: number, max: number | null): string {
  if (max === null) return `${groupDigits(String(min))} or more blocks`;
  if (min === max) return `${groupDigits(String(min))} ${min === 1 ? "block" : "blocks"}`;
  return `${groupDigits(String(min))}–${groupDigits(String(max))} blocks`;
}

/** `1` → `"1st"`, `2` → `"2nd"`, `11` → `"11th"`, `23` → `"23rd"`. */
export function ordinal(n: number): string {
  const teen = n % 100 >= 11 && n % 100 <= 13;
  const suffix = teen ? "th" : (["th", "st", "nd", "rd"][n % 10] ?? "th");
  return `${groupDigits(String(n))}${suffix}`;
}

/** A day from Unix seconds, in UTC: `"2031-04-07"`. For estimated dates, where the time of day would be noise. */
export function formatDay(unixSeconds: number): string {
  return new Date(unixSeconds * 1000).toISOString().slice(0, 10);
}
