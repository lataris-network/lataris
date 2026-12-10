// What a payment from the Send page can spend, so the amount is checked against the coins it may
// really use. Savings coins (docs/WALLET.md, "Savings"; SPEC [WAL-12]) are kept out of the ordinary
// balance and spent only when named under "Choose coins": a named savings coin must count.

import type { Coin } from "./api";

/** A savings coin (P2SLH or hybrid lock): outside the ordinary balance. */
export function isSavingsCoin(c: Pick<Coin, "kind">): boolean {
  return c.kind === "hybrid" || c.kind === "p2slh";
}

/** What a payment can spend, in base units, or null while the chosen coins are not known yet (the
 * wallet then decides).
 *
 * - No coin chosen: the ordinary confirmed balance (the wallet never adds a savings coin itself).
 * - Coins chosen, nothing added: what the chosen coins hold, savings coins included.
 * - Coins chosen, "add other coins": that, plus the ordinary balance; a chosen ordinary coin is
 *   counted once. */
export function spendableUnits(
  confirmedUnits: number,
  coins: readonly Coin[] | undefined,
  inputs: readonly string[],
  addOthers: boolean,
): number | null {
  if (inputs.length === 0) return confirmedUnits;
  if (coins === undefined) return null;
  const chosen = new Set(inputs);
  const picked = coins.filter((c) => chosen.has(c.outpoint));
  const held = picked.reduce((n, c) => n + c.amount_units, 0);
  if (!addOthers) return held;
  const ordinaryPicked = picked.filter((c) => !isSavingsCoin(c)).reduce((n, c) => n + c.amount_units, 0);
  return held + Math.max(0, confirmedUnits - ordinaryPicked);
}
