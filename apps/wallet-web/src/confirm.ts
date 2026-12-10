import type { WalletTx } from "./api";
import { t } from "./i18n/t";
// The confirmation meter (ADR 0011). Security comes from work done on top of a payment, and work
// is bought per unit of time, not per block. So the steps are times: about a minute of the
// network's work for a small payment, ten minutes for everyday amounts, an hour for large ones.
// With one-minute blocks that is 1, 10 and 60 confirmations.
//
// No step is "final" (review finding R-02): how hard an hour of work is to redo depends on how much
// hash power the network has against what an attacker can rent, and SHA-256 hash power is for rent.
// The meter says so instead of promising finality (ADR 0014).

/** Target seconds between blocks (SPEC §6.1). */
export const BLOCK_SECONDS: Record<string, number> = { main: 60, devnet: 30, regtest: 600 };

/** The steps, in seconds of the network's work. */
const STEPS = { small: 60, everyday: 600, large: 3_600 } as const;

export type Stage = "seen" | "small" | "everyday" | "large";

export interface Meter {
  stage: Stage;
  /** Confirmations each step needs on this network. */
  small: number;
  everyday: number;
  large: number;
  /** One sentence for the user. */
  summary: string;
}

/** Shown under the meter once a payment is in a block: confirmations are never final. */
export const CAVEAT = t("confirm.confirmations_are_never_final_how_hard");

function blocksFor(seconds: number, spacing: number): number {
  return Math.max(1, Math.ceil(seconds / spacing));
}

function about(blocks: number, spacing: number): string {
  const seconds = blocks * spacing;
  if (seconds < 60) return t("confirm.about_seconds", { seconds });
  const minutes = Math.round(seconds / 60);
  if (minutes === 1) return t("confirm.about_a_minute");
  if (minutes < 90) return t("confirm.about_minutes", { minutes });
  return t("confirm.about_hours", { hours: Math.round(minutes / 60) });
}

function plural(n: number): string {
  return `${n} ${n === 1 ? t("confirm.confirmation") : t("confirm.confirmations")}`;
}

export function meter(network: string, confirmations: number): Meter {
  const spacing = BLOCK_SECONDS[network] ?? 60;
  const small = blocksFor(STEPS.small, spacing);
  const everyday = blocksFor(STEPS.everyday, spacing);
  const large = blocksFor(STEPS.large, spacing);
  const toGo = (target: number) =>
    t("confirm.count_more_about", { count: plural(target - confirmations), time: about(target - confirmations, spacing) });
  if (confirmations < small) {
    return {
      stage: "seen",
      small,
      everyday,
      large,
      summary:
        confirmations === 0
          ? t("confirm.not_yet_in_a_block_safe", { v0: plural(small), v1: about(small, spacing) })
          : t("confirm.in_a_block_safe_for_small", { v0: toGo(small) }),
    };
  }
  if (confirmations < everyday) {
    return {
      stage: "small",
      small,
      everyday,
      large,
      summary: t("confirm.safe_for_small_payments_everyday_amounts", { v0: toGo(everyday) }),
    };
  }
  if (confirmations < large) {
    return {
      stage: "everyday",
      small,
      everyday,
      large,
      summary: t("confirm.safe_for_everyday_amounts_large_amounts", { v0: toGo(large) }),
    };
  }
  return {
    stage: "large",
    small,
    everyday,
    large,
    summary: t("confirm.an_hour_or_more_of_the", {  }),
  };
}

/** Seconds of the network's work at which each step is reached. */
export const WORK_STEPS = STEPS;

/** The meter by the work on top of a payment, when the wallet service knows it. */
export interface WorkMeter {
  stage: Stage;
  /** Seconds of the network's work at its recent rate (an estimate). */
  seconds: number;
  /** One sentence for the user: how much work, never "safe" or "final". */
  summary: string;
  /** The usual waits, in work. */
  waits: string;
}

/**
 * The meter from the work on top of a payment (`gettransactionwork`'s `seconds_of_work`): the
 * same steps as the count of blocks, but measured in the network's work rather than assumed from
 * the number of blocks (ADR 0014).
 */
export function workMeter(seconds: number): WorkMeter {
  const s = Math.max(0, Math.floor(seconds));
  const stage: Stage =
    s >= STEPS.large ? "large" : s >= STEPS.everyday ? "everyday" : s >= STEPS.small ? "small" : "seen";
  const minutes = Math.round(s / 60);
  let summary: string;
  // Under a second happens where blocks come faster than the target (regtest, a burst of hash power).
  if (s < 1) summary = t("confirm.work_under_a_second");
  else if (s === 1) summary = t("confirm.work_a_second");
  else if (s < 60) summary = t("confirm.work_seconds", { seconds: s });
  else if (minutes === 1) summary = t("confirm.work_a_minute");
  else if (minutes < 90) summary = t("confirm.work_minutes", { minutes });
  else summary = t("confirm.work_hours", { hours: Math.round(minutes / 60) });
  return { stage, seconds: s, summary, waits: t("confirm.work_usual_waits") };
}

/**
 * The work on top of a confirmed payment as seconds of the network's work, when the wallet
 * service had the figure from the node (`gettransaction`'s `work`); `null` otherwise, and the
 * meter then counts blocks.
 */
export function workSeconds(tx: Pick<WalletTx, "status" | "work">): number | null {
  const w = tx.work;
  if (tx.status !== "confirmed" || !w || !w.available || w.status !== "confirmed") return null;
  return typeof w.seconds_of_work === "number" ? w.seconds_of_work : null;
}
