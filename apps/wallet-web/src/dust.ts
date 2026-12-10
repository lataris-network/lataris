// The dust warning (docs/WALLET.md, "Dust warning"): a payment worth less than the fee of spending
// it later costs its receiver more to use than it holds. "Later" is priced at the node's current
// estimate, or at the payment's own fee rate when that is higher, as the wallet service does.

/** The fee of spending one output of `inputWeight` weight units at `rate` units/vB, rounded up as
 * the wallet rounds a vsize (crates/ltr-wallet/src/coinselect.rs, `fee_for`). */
export function spendCost(inputWeight: number, rate: number): number {
  return Math.ceil(inputWeight / 4) * rate;
}

/** Whether `units` is worth less than `cost` units, the cost of spending it later. Equal is not
 * uneconomic, as in the wallet (crates/ltr-wallet/src/fees.rs). */
export function isUneconomic(units: bigint, cost: number): boolean {
  return units < BigInt(cost);
}
