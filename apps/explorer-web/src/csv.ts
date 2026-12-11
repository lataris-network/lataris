// The CSV of an address's history, built in the browser. Machine readable in every language: amounts always
// use "." and 8 digits and never any grouping, times are ISO 8601 in UTC, lines end in CRLF (RFC 4180).

/** One confirmed transaction of an address, as the explorer's API lists it (amounts in base units). */
export interface HistoryRow {
  txid: string;
  height: number;
  time: number;
  received: number;
  sent: number;
}

export const CSV_COLUMNS = ["txid", "block_height", "time_utc", "received", "sent", "net"] as const;

const UNITS_PER_COIN = 100_000_000n;

/** Base units as a plain decimal number of coins: 8 fraction digits, "." as the point, a leading "-" when
 * negative, no grouping. Whole-number arithmetic only. */
export function plainCoins(units: number | bigint): string {
  const u = typeof units === "bigint" ? units : BigInt(units);
  const abs = u < 0n ? -u : u;
  const frac = (abs % UNITS_PER_COIN).toString().padStart(8, "0");
  return `${u < 0n ? "-" : ""}${abs / UNITS_PER_COIN}.${frac}`;
}

/** A Unix time (seconds) as ISO 8601 in UTC without fractions: `2026-12-11T09:30:00Z`. */
export function isoUtc(unixSeconds: number): string {
  const d = new Date(unixSeconds * 1000);
  return Number.isNaN(d.getTime()) ? "" : d.toISOString().replace(/\.\d{3}Z$/, "Z");
}

/** A plain number as written by `plainCoins` or a whole number. */
const NUMBER = /^-?\d+(\.\d+)?$/;
/** What a spreadsheet reads as the start of a formula. */
const FORMULA = /^[=+\-@\t\r]/;

/** One field: text a spreadsheet could read as a formula gets a single quote in front (numbers, a negative
 * one included, are left as they are), and a field with a comma, quote or line break is quoted. */
export function csvField(text: string): string {
  const safe = FORMULA.test(text) && !NUMBER.test(text) ? `'${text}` : text;
  return /[",\r\n]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
}

/** The rows as CSV text: the header, then one line per transaction in the order given, each ended by CRLF. */
export function historyCsv(rows: readonly HistoryRow[]): string {
  const line = (fields: string[]) => `${fields.map(csvField).join(",")}\r\n`;
  let out = line([...CSV_COLUMNS]);
  for (const r of rows) {
    out += line([
      r.txid,
      String(r.height),
      isoUtc(r.time),
      plainCoins(r.received),
      plainCoins(r.sent),
      plainCoins(BigInt(r.received) - BigInt(r.sent)),
    ]);
  }
  return out;
}

/** The download's file name. An address is letters and digits; anything else is dropped. */
export function csvFileName(address: string): string {
  return `lataris-${address.replace(/[^A-Za-z0-9._-]/g, "")}.csv`;
}
