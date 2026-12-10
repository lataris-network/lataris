// A payment as the person checks it before signing (Send's review, a speed-up): its outputs as this
// wallet judges them by its own keys. The roles a PSLT's maker wrote ("payment", "change") are never
// trusted: an output is change only when the wallet itself says so (`mine === "change"`), so a payment
// cannot be hidden as change, nor its amount left out of what is shown.

import type { Decoded } from "./api";

export type DecodedOutput = Decoded["outputs"][number];

export interface PaymentReview {
  /** Every output that is not this wallet's own change: money leaving it, or paid to one of its own
   * receive addresses (`mine === "receive"`). Each is shown with its amount and address in full. */
  payments: DecodedOutput[];
  /** The outputs this wallet judges its change. */
  change: DecodedOutput[];
  paymentUnits: number;
  changeUnits: number;
  /** What leaves the wallet: the service's `leaves_wallet` (its inputs less its own outputs) where it
   * gives one, otherwise the payments and the fee. */
  totalUnits: number;
  /** Why the wallet would refuse to sign it; any warning means it will refuse. */
  warnings: string[];
  /** Offered for signing: for this network, and no warning. */
  signable: boolean;
}

const sum = (outputs: DecodedOutput[]) => outputs.reduce((n, o) => n + o.amount_units, 0);

export function reviewPayment(d: Decoded): PaymentReview {
  const change = d.outputs.filter((o) => o.mine === "change");
  const payments = d.outputs.filter((o) => o.mine !== "change");
  const paymentUnits = sum(payments);
  const warnings = d.warnings ?? [];
  return {
    payments,
    change,
    paymentUnits,
    changeUnits: sum(change),
    totalUnits: d.leaves_wallet_units ?? paymentUnits + d.fee_units,
    warnings,
    signable: d.network_matches && warnings.length === 0,
  };
}
