// The confirmation meter (ADR 0011), with the same steps and wording as the web wallet's
// (apps/wallet-web/src/confirm.ts). Security comes from work done on top of a payment, and work is
// bought per unit of time, not per block, so the steps are times: about a minute of the network's
// work for a small payment, ten minutes for everyday amounts, an hour for large ones.
//
// No step is called "final": how hard an hour of work is to redo depends on how much hash power the
// network has against what an attacker can rent. The caveat says so in plain words.

import type { Network } from "./network.js";

/** Target seconds between blocks (SPEC §6.1; `target_spacing` in crates/ltr-consensus/src/params.rs). */
export const BLOCK_SECONDS: Readonly<Record<Network, number>> = { main: 60, devnet: 30, regtest: 600 };

const STEPS = { small: 60, everyday: 600, large: 3_600 } as const;

/** Where a payment stands on the meter. */
export type MeterStage = "seen" | "small" | "everyday" | "large";

export interface Meter {
  stage: MeterStage;
  /** Confirmations each step needs on this network. */
  small: number;
  everyday: number;
  large: number;
  /** One sentence for the user. */
  summary: string;
}

/** Shown under the meter once a payment is in a block: confirmations are never final. */
export const CONFIRMATION_CAVEAT =
  "Each confirmation makes a payment harder to reverse. On a young network, wait longer for large amounts.";

function blocksFor(seconds: number, spacing: number): number {
  return Math.max(1, Math.ceil(seconds / spacing));
}

function about(blocks: number, spacing: number): string {
  const seconds = blocks * spacing;
  if (seconds < 60) return `about ${seconds} seconds`;
  const minutes = Math.round(seconds / 60);
  if (minutes === 1) return "about a minute";
  if (minutes < 90) return `about ${minutes} minutes`;
  return `about ${Math.round(minutes / 60)} hours`;
}

/** `"1 confirmation"`, `"2 confirmations"`. */
export function confirmationsText(n: number): string {
  return `${n.toLocaleString("en-US")} ${n === 1 ? "confirmation" : "confirmations"}`;
}

/** The meter for a payment with `confirmations` on `network`. */
export function confirmationMeter(network: Network, confirmations: number): Meter {
  const spacing = BLOCK_SECONDS[network];
  const small = blocksFor(STEPS.small, spacing);
  const everyday = blocksFor(STEPS.everyday, spacing);
  const large = blocksFor(STEPS.large, spacing);
  const toGo = (target: number) =>
    `${confirmationsText(target - confirmations)} more, ${about(target - confirmations, spacing)}`;
  if (confirmations < small) {
    return {
      stage: "seen",
      small,
      everyday,
      large,
      summary:
        confirmations === 0
          ? `Not yet in a block. Safe for small payments after ${confirmationsText(small)} (${about(small, spacing)}).`
          : `In a block. Safe for small payments after ${toGo(small)}.`,
    };
  }
  if (confirmations < everyday) {
    return { stage: "small", small, everyday, large, summary: `Safe for small payments. Everyday amounts after ${toGo(everyday)}.` };
  }
  if (confirmations < large) {
    return { stage: "everyday", small, everyday, large, summary: `Safe for everyday amounts. Large amounts after ${toGo(large)}.` };
  }
  return {
    stage: "large",
    small,
    everyday,
    large,
    summary: "An hour or more of the network’s work is on top of this payment. That is the usual wait for large amounts.",
  };
}

/** One step of the meter as a screen lists it: the steps it stands for and the confirmations they need. */
export interface MeterStep {
  /** The steps this line stands for, in order: one, or several that need the same confirmations. */
  stages: readonly ("small" | "everyday" | "large")[];
  /** Confirmations needed on this network. */
  confirmations: number;
}

/**
 * The meter's steps for a screen that lists them, with steps that need the same number of confirmations
 * on this network merged into one line. On regtest (600 s blocks) a small payment and an everyday amount
 * both need 1 confirmation; listing them as two identical lines reads as a mistake.
 */
export function meterSteps(meter: Pick<Meter, "small" | "everyday" | "large">): MeterStep[] {
  const steps: MeterStep[] = [];
  for (const stage of ["small", "everyday", "large"] as const) {
    const last = steps[steps.length - 1];
    if (last && last.confirmations === meter[stage]) {
      steps[steps.length - 1] = { stages: [...last.stages, stage], confirmations: last.confirmations };
    } else {
      steps.push({ stages: [stage], confirmations: meter[stage] });
    }
  }
  return steps;
}
