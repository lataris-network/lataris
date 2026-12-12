// Savings accounts (docs/WALLET.md, "Savings"; SPEC [WAL-12]): P2SLH and hybrid outputs, active on
// regtest only, with an SLH-DSA half from a new crate that nobody has audited. What the page says
// about a lock, a migration plan and a migration in progress, kept here so it can be tested.

import { formatAmount, formatNumber } from "@ltr/ui-kit";
import { ApiError, Code, type MigrationPlan, type MigrationRequest, type MigrationSchedule, type SavingsKind } from "./api";
import { t } from "./i18n/t";

/** The kind of lock in words. */
export function kindLabel(kind: SavingsKind | string): string {
  switch (kind) {
    case "hybrid":
      return t("savings.hybrid_ml_dsa_and_slh_dsa");
    case "p2slh":
      return t("savings.p2slh_slh_dsa_only");
    default:
      return kind;
  }
}

/** The most batches a migration can be split into (the wallet's limit). */
export const MAX_BATCHES = 100;

export interface MigrationForm {
  feeRate: string;
  batches: string;
  spacing: string;
}

/** Whole numbers from the form, or what is wrong with them. An empty fee rate is the node's
 * estimate. */
export function migrationRequest(f: MigrationForm): { request: MigrationRequest } | { error: string } {
  const whole = (v: string) => (/^\d+$/.test(v.trim()) ? Number(v.trim()) : null);
  const request: MigrationRequest = {};
  if (f.feeRate.trim() !== "") {
    const rate = whole(f.feeRate);
    if (rate === null || rate < 1) return { error: t("savings.the_fee_rate_is_a_whole") };
    request.fee_rate = rate;
  }
  const batches = whole(f.batches);
  if (batches === null || batches < 1 || batches > MAX_BATCHES) {
    return { error: t("savings.the_number_of_batches_is_a", { MAX_BATCHES }) };
  }
  const spacing = whole(f.spacing);
  if (spacing === null || !Number.isSafeInteger(spacing)) {
    return { error: t("savings.the_blocks_between_batches_is_a") };
  }
  request.batches = batches;
  request.spacing_blocks = spacing;
  return { request };
}

/** A plan as the page shows it: the dry run's answer, the request that asked for it, and the form it
 * was read from. */
export interface ShownPlan {
  plan: MigrationPlan;
  asked: MigrationRequest;
  form: MigrationForm;
}

/** The plan to show and run for the form as it is now: none once any field differs from the form the
 * plan was made from (an answer that arrives after a change is not shown either). */
export function currentPlan(shown: ShownPlan | null, form: MigrationForm): MigrationPlan | null {
  if (shown === null) return null;
  const f = shown.form;
  return f.feeRate === form.feeRate && f.batches === form.batches && f.spacing === form.spacing ? shown.plan : null;
}

/**
 * The run of exactly the plan shown: its fee rate (the node's estimate may have moved since) and spacing,
 * the number of batches it was planned with (the planner may have made more or fewer), and the coins of
 * each batch in order, which the service checks against its own plan before it signs anything.
 */
export function runRequest(shown: ShownPlan): MigrationRequest & { expect_batches: string[][] } {
  return {
    fee_rate: shown.plan.fee_rate,
    batches: shown.asked.batches,
    spacing_blocks: shown.plan.spacing_blocks,
    expect_batches: shown.plan.batches.map((b) => [...b.coins]),
  };
}

/** The service refused a run because its plan is no longer the plan shown (coins arrived, were spent,
 * or matured since the dry run). */
export function planChanged(e: unknown): boolean {
  return e instanceof ApiError && e.code === Code.BAD_PARAMETER && /^the plan changed/i.test(e.message);
}

/** One sentence for a plan: what moves, what it costs, when. */
export function planSummary(p: MigrationPlan): string {
  if (p.batches.length === 0) {
    return t("savings.nothing_to_move_no_spendable_coin");
  }
  const coins = p.batches.reduce((n, b) => n + b.count, 0);
  const what = t("savings.v0_in_v1", { v0: t("common.n_coins", { count: coins }), v1: t("common.n_batches", { count: p.batches.length }) });
  const target = p.target === "p2slh" ? "P2SLH" : "hybrid";
  const money = t("savings.v0_arrive_in_target_savings_for", { v0: formatAmount(p.total_output_units), target, v2: formatAmount(p.total_fee_units) });
  const later = p.batches.length - p.due_now;
  const when =
    later === 0
      ? t("savings.all_of_it_now")
      : p.due_now === 0
        ? t("savings.nothing_now_the_next_batch_is", { v0: formatNumber(p.batches[0]?.not_before ?? 0) })
        : t("savings.v0_now_the_rest_from_block", { v0: t("common.n_batches", { count: p.due_now }), v1: formatNumber(p.batches[p.due_now]?.not_before ?? 0) });
  return `${what}: ${money}; ${when}.`;
}

/** The least a new output of each savings kind may hold, in base units (the wallet's and the
 * nodes' dust limits, [POL-3]). */
export const DUST_LIMIT_UNITS: Record<SavingsKind, number> = { hybrid: 10_000, p2slh: 6_000 };

/** What is skipped, in words; empty when nothing is. */
export function skippedText(p: MigrationPlan): string[] {
  const out: string[] = [];
  if (p.skipped_dust.length > 0) out.push(t("savings.skipped_dust", { count: p.skipped_dust.length }));
  if (p.skipped_small.length > 0) {
    const target = p.target === "p2slh" ? "P2SLH" : "hybrid";
    out.push(t("savings.skipped_small", { count: p.skipped_small.length, limit: formatAmount(DUST_LIMIT_UNITS[p.target]), target }));
  }
  if (p.skipped_frozen > 0) out.push(t("savings.skipped_frozen", { count: p.skipped_frozen }));
  if (p.skipped_waiting > 0) out.push(t("savings.skipped_waiting", { count: p.skipped_waiting }));
  return out;
}

/** A migration in progress, in words. */
export function scheduleText(s: MigrationSchedule, tip: number | null): string {
  const due = tip !== null && s.next_height <= tip + 1;
  const every = s.spacing_blocks > 0 ? t("savings.then_one_every", { count: s.spacing_blocks }) : "";
  return due
    ? t("savings.migration_due", { count: s.batches_left })
    : t("savings.migration_later", { count: s.batches_left, height: formatNumber(s.next_height), every });
}
