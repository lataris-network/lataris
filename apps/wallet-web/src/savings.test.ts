import { describe, expect, it } from "vitest";
import { NBSP } from "@ltr/ui-kit";
import { ApiError, Code, type MigrationBatch, type MigrationPlan } from "./api";
import {
  currentPlan,
  kindLabel,
  migrationRequest,
  planChanged,
  planSummary,
  runRequest,
  scheduleText,
  type ShownPlan,
  skippedText,
} from "./savings";

const batch = (not_before: number, due: boolean, count = 2): MigrationBatch => ({
  coins: [],
  count,
  vsize: 2_000,
  not_before,
  due,
  over_cap: null,
  input: "100",
  input_units: 10_000_000_000,
  fee: "0.00004",
  fee_units: 4_000,
  output: "99.99996",
  output_units: 9_999_996_000,
});

const plan = (batches: MigrationBatch[], extra: Partial<MigrationPlan> = {}): MigrationPlan => ({
  target: "hybrid",
  fee_rate: 2,
  tip: 110,
  continuing: false,
  spacing_blocks: 0,
  batches,
  due_now: batches.filter((b) => b.due).length,
  skipped_dust: [],
  skipped_small: [],
  skipped_frozen: 0,
  skipped_waiting: 0,
  notice: "",
  privacy: "",
  dry_run: true,
  total_input: "",
  total_input_units: batches.reduce((n, b) => n + b.input_units, 0),
  total_fee: "",
  total_fee_units: batches.reduce((n, b) => n + b.fee_units, 0),
  total_output: "",
  total_output_units: batches.reduce((n, b) => n + b.output_units, 0),
  ...extra,
});

describe("savings in words", () => {
  it("names the kinds", () => {
    expect(kindLabel("hybrid")).toBe("Hybrid (ML-DSA and SLH-DSA)");
    expect(kindLabel("p2slh")).toBe("P2SLH (SLH-DSA only)");
  });

  it("reads the migration form as whole numbers, or says what is wrong", () => {
    expect(migrationRequest({ feeRate: "", batches: "1", spacing: "0" })).toEqual({
      request: { batches: 1, spacing_blocks: 0 },
    });
    expect(migrationRequest({ feeRate: " 3 ", batches: "4", spacing: "144" })).toEqual({
      request: { fee_rate: 3, batches: 4, spacing_blocks: 144 },
    });
    expect(migrationRequest({ feeRate: "0", batches: "1", spacing: "0" })).toHaveProperty("error");
    expect(migrationRequest({ feeRate: "1.5", batches: "1", spacing: "0" })).toHaveProperty("error");
    expect(migrationRequest({ feeRate: "", batches: "0", spacing: "0" })).toHaveProperty("error");
    expect(migrationRequest({ feeRate: "", batches: "101", spacing: "0" })).toHaveProperty("error");
    expect(migrationRequest({ feeRate: "", batches: "2", spacing: "-1" })).toHaveProperty("error");
  });

  it("sums a plan up: what moves, the fee, and when", () => {
    expect(planSummary(plan([]))).toMatch(/^Nothing to move/);
    expect(planSummary(plan([batch(111, true), batch(111, true, 1)]))).toBe(
      `3 coins in 2 batches: 199.99992${NBSP}LTR arrive in hybrid savings for 0.00008${NBSP}LTR in fees; all of it now.`,
    );
    expect(planSummary(plan([batch(111, true), batch(115, false), batch(119, false)]))).toMatch(
      /; 1 batch now, the rest from block 115\.$/,
    );
    expect(planSummary(plan([batch(120, false)], { target: "p2slh" }))).toMatch(
      /in P2SLH savings .*; nothing now; the next batch is due at block 120\.$/,
    );
  });

  it("says what is left behind and why", () => {
    expect(skippedText(plan([]))).toEqual([]);
    const p = plan([], {
      skipped_dust: [{ outpoint: "a:0", amount: "0.00006", amount_units: 6_000 }],
      skipped_frozen: 2,
      skipped_waiting: 99,
    });
    expect(skippedText(p)).toEqual([
      "1 coin is left where it is: worth less than moving it would cost.",
      "2 frozen coins are left alone.",
      "99 coins wait for a block or to mature, and can move in a later run.",
    ]);
  });

  it("tells a batch too small for a savings output apart from dust", () => {
    // An 11,000-unit coin pays its own move at 1 unit/vB, but alone in a batch it would leave
    // about 9,600 units: below the hybrid dust limit, not worth less than moving it.
    const small = { outpoint: "b:1", amount: "0.00011", amount_units: 11_000 };
    expect(skippedText(plan([], { skipped_small: [small] }))).toEqual([
      `1 coin is left where it is: it pays for its own move, but its batch would leave less than 0.0001${NBSP}LTR, the least a hybrid output may hold. Fewer batches may move it.`,
    ]);
    const two = skippedText(plan([], { target: "p2slh", skipped_small: [small, { ...small, outpoint: "b:2" }] }));
    expect(two).toEqual([
      `2 coins are left where they are: each pays for its own move, but their batches would leave less than 0.00006${NBSP}LTR, the least a P2SLH output may hold. Fewer batches may move them.`,
    ]);
    expect(two.join(" ")).not.toMatch(/worth less than moving/);
  });

  it("runs exactly the plan shown: its fee rate, spacing and batch count, and the coins of each batch", () => {
    // Planned with the fee rate left empty (the node's estimate, 7 then) and 3 batches asked for; the
    // planner made 2 (a third would have been too small).
    const form = { feeRate: "", batches: "3", spacing: "6" };
    const asked = { batches: 3, spacing_blocks: 6 };
    const shown: ShownPlan = {
      plan: plan([{ ...batch(111, true), coins: ["aa:0", "bb:1"] }, { ...batch(117, false), coins: ["cc:2"] }], {
        fee_rate: 7,
        spacing_blocks: 6,
      }),
      asked,
      form,
    };
    expect(runRequest(shown)).toEqual({
      fee_rate: 7,
      batches: 3,
      spacing_blocks: 6,
      expect_batches: [["aa:0", "bb:1"], ["cc:2"]],
    });
    // A migration in progress keeps its own spacing: the plan's, not the form's.
    expect(runRequest({ ...shown, plan: { ...shown.plan, spacing_blocks: 144, continuing: true } }).spacing_blocks).toBe(144);
  });

  it("puts the plan away once the form differs from the one it was made from", () => {
    const form = { feeRate: "2", batches: "2", spacing: "3" };
    const shown: ShownPlan = { plan: plan([batch(111, true)]), asked: { fee_rate: 2, batches: 2, spacing_blocks: 3 }, form };
    expect(currentPlan(null, form)).toBeNull();
    expect(currentPlan(shown, { ...form })).toBe(shown.plan);
    expect(currentPlan(shown, { ...form, feeRate: "20" })).toBeNull();
    expect(currentPlan(shown, { ...form, batches: "1" })).toBeNull();
    expect(currentPlan(shown, { ...form, spacing: "0" })).toBeNull();
  });

  it("knows the service's refusal of a run whose plan changed", () => {
    expect(planChanged(new ApiError(200, "the plan changed since the dry run: plan again", Code.BAD_PARAMETER))).toBe(true);
    expect(planChanged(new ApiError(200, "batches must be 1..=100", Code.BAD_PARAMETER))).toBe(false);
    expect(planChanged(new ApiError(200, "the plan changed", Code.WALLET))).toBe(false);
    expect(planChanged(new Error("the plan changed"))).toBe(false);
  });

  it("says when the next batch of a migration in progress is due", () => {
    const s = { kind: "hybrid" as const, batches_left: 2, spacing_blocks: 4, next_height: 115 };
    expect(scheduleText(s, 114)).toMatch(/2 batches are left, and the next one is due now/);
    expect(scheduleText(s, 110)).toBe(
      "A migration is in progress. 2 batches are left, the next one due at block 115, then one every 4 blocks. Come back then and run it again, because a locked wallet cannot sign on its own.",
    );
  });
});
