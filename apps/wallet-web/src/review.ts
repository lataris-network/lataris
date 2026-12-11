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

const outputKey = (o: DecodedOutput) => `${o.address ?? ""}|${o.lock ?? ""}|${o.amount_units}`;

/**
 * Whether two decodes show the same payment: the transaction id (which covers every input, output and
 * the lock time, never the signatures), the outputs one by one, and the fee. Send decodes the PSLT it
 * is about to sign, and again the PSLT that came back signed: only a payment that still reads as it was
 * reviewed is broadcast.
 */
export function samePayment(reviewed: Decoded, signed: Decoded): boolean {
  return (
    reviewed.txid === signed.txid &&
    reviewed.fee_units === signed.fee_units &&
    reviewed.outputs.length === signed.outputs.length &&
    reviewed.outputs.every((o, i) => {
      const other = signed.outputs[i];
      return other !== undefined && outputKey(o) === outputKey(other);
    })
  );
}

/** What signing a reviewed payment needs of the wallet service (`wallet` in api.ts). */
export interface Signer {
  sign(pslt: string, allowHighFee?: boolean): Promise<{ pslt: string; complete: boolean }>;
  decode(pslt: string): Promise<Decoded>;
}

/**
 * Sign the PSLT the person reviewed as `reviewed`, and give back the signed PSLT only when every input is
 * signed and it still reads as that payment ({@link samePayment}): Send, Cancel and Speed up broadcast
 * nothing else. `text` is what the person reads when it is not.
 */
export async function signReviewed(
  w: Signer,
  pslt: string,
  reviewed: Decoded,
  allowHighFee: boolean,
  text: { incomplete: string; changed: string },
): Promise<string> {
  const signed = await w.sign(pslt, allowHighFee);
  if (!signed.complete) throw new Error(text.incomplete);
  if (!samePayment(reviewed, await w.decode(signed.pslt))) throw new Error(text.changed);
  return signed.pslt;
}
