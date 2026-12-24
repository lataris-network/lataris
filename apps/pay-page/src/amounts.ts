import { amountParts } from "@ltr/ui-kit";

/** The amount as a plain decimal for a wallet's amount field: Latin digits, a point, no grouping, no
 * trailing zeros, every decimal the units carry (`150000000` is `1.5`, `1` is `0.00000001`). */
export function plainAmount(units: bigint): string {
  return amountParts(units).plain;
}
