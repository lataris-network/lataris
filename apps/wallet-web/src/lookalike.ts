// Warnings about the address a payment goes to: one that looks like an address the person knows but is
// not it (a look-alike, the trick of an address made to match the first and last characters people
// check), and one never paid before. Both are judged from the addresses of the PSLT the wallet will sign
// (review.ts), against the address book and the addresses this wallet has paid.

/** The characters at each end of an address's body that are compared (the first includes the version). */
export const EDGE = 4;

/** What follows the prefix and its separator (`rlt1`, `tlt1`, `lt1`): the version character and the program. */
function body(address: string): string {
  const a = address.trim().toLowerCase();
  return a.slice(a.indexOf("1") + 1);
}

/** Two different addresses that start and end with the same characters. */
export function resembles(a: string, b: string): boolean {
  const x = body(a);
  const y = body(b);
  if (x === y || x.length < 2 * EDGE || y.length < 2 * EDGE) return false;
  return x.slice(0, EDGE) === y.slice(0, EDGE) && x.slice(-EDGE) === y.slice(-EDGE);
}

/** The known address `address` looks like but is not, or `null`. An address that is itself known is
 * never a look-alike. */
export function lookalike(address: string, known: readonly string[]): string | null {
  const a = address.trim().toLowerCase();
  if (known.some((k) => k.trim().toLowerCase() === a)) return null;
  return known.find((k) => resembles(a, k)) ?? null;
}

/** True when `address` is none of the `known` addresses (contacts, addresses already paid, the wallet's own). */
export function firstTime(address: string, known: readonly string[]): boolean {
  const a = address.trim().toLowerCase();
  return !known.some((k) => k.trim().toLowerCase() === a);
}

export interface AddressWarning {
  address: string;
  /** The known address it resembles, when it does. */
  lookalikeOf: string | null;
  /** Never paid, not in the address book, and not this wallet's own. */
  firstTime: boolean;
}

/** The warnings for each of `addresses` (the outputs that leave the wallet). Only those with one. */
export function warningsFor(addresses: readonly string[], known: readonly string[]): AddressWarning[] {
  return addresses
    .map((address) => ({ address, lookalikeOf: lookalike(address, known), firstTime: firstTime(address, known) }))
    .filter((w) => w.lookalikeOf !== null || w.firstTime);
}
