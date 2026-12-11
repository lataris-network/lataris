// The recipients of one payment (Send): several addresses with an amount each, or one address that gets
// everything the wallet can spend, the fee taken out of it. The wallet service takes the outputs as an
// object keyed by address, so an address can be paid once per payment: a second row for the same address
// is refused here, with its row named, instead of one amount silently replacing the other.

import { type Parsed, parseCoins } from "./amount";
import { t as tr } from "./i18n/t";

export interface Recipient {
  /** Stable while the row is on screen (a React key). */
  id: number;
  address: string;
  amount: string;
}

/** The most recipients in one payment. The service takes more; a person checking them cannot. */
export const MAX_RECIPIENTS = 20;

/** The key an address is compared under: addresses are not case-sensitive (all lower or all upper). */
export const addressKey = (address: string): string => address.trim().toLowerCase();

/** For each row, the number of the earlier row (1-based) with the same address, or null. */
export function duplicateOf(rows: readonly Pick<Recipient, "address">[]): (number | null)[] {
  const first = new Map<string, number>();
  return rows.map((r, i) => {
    const k = addressKey(r.address);
    if (k === "") return null;
    const seen = first.get(k);
    if (seen === undefined) {
      first.set(k, i + 1);
      return null;
    }
    return seen;
  });
}

/** A row's amount as the wallet reads it, or why it cannot be. */
export function amountOf(row: Pick<Recipient, "amount">): Parsed {
  return parseCoins(row.amount);
}

/** The error of a duplicate row, in words. */
export function duplicateError(of: number): string {
  return tr("send.this_address_is_already_row_n", { n: of });
}

/** The outputs of a payment as `createpslt` takes them, in the order of the rows. */
export function outputsOf(rows: readonly Recipient[]): { address: string; amount: string }[] {
  return rows.map((r) => {
    const p = parseCoins(r.amount);
    return { address: r.address.trim(), amount: p.ok ? p.text : r.amount.trim() };
  });
}

/** The total of the rows' amounts in units, or null while any is missing or wrong. */
export function totalUnits(rows: readonly Pick<Recipient, "amount">[]): bigint | null {
  let sum = 0n;
  for (const r of rows) {
    const p = parseCoins(r.amount);
    if (!p.ok) return null;
    sum += p.units;
  }
  return sum;
}
