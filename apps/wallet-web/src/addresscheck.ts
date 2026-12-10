// Send's address check: the wallet validates the address as it is typed (debounced), and the payment is
// built from a check only if that check was for exactly the address in the field now. A check made for
// an earlier text, or one that answers late for a text since changed, is never used for another.

import type { Validation } from "./api";

/** The wallet's answer about an address, and the text (trimmed) it was asked about. */
export interface AddressCheck {
  for: string;
  result: Validation;
}

/** The check that holds for `address` as it is now, or null (none yet, or one for another text). */
export function checkFor(check: AddressCheck | null, address: string): Validation | null {
  return check !== null && check.for === address.trim() ? check.result : null;
}

/** On submit: the valid check to build the payment from without asking again, or null to have the
 * wallet check the address as it is now first. */
export function reusableCheck(
  check: AddressCheck | null,
  address: string,
): Extract<Validation, { valid: true }> | null {
  const v = checkFor(check, address);
  return v?.valid ? v : null;
}
