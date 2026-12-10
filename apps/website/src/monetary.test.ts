import { describe, expect, it } from "vitest";
import {
  COIN,
  DEVNET,
  eras,
  FULL_BLOCK_ESTIMATE,
  formatInt,
  formatLtr,
  MAIN,
  MAX_MONEY,
  type MonetaryParams,
  oddAfterHalvings,
  REGTEST,
  subsidy,
  totalSupply,
} from "./monetary";
import { repoText } from "./repo.test-helpers";

/** The value of `field: <expr>,` in one network's NetDef in params.rs, as an integer. */
function paramsField(block: string, field: string): bigint {
  const m = new RegExp(`\\n\\s*${field}: ([0-9_]+)( \\* COIN)?,`).exec(block);
  if (!m?.[1]) throw new Error(`${field} not found in params.rs`);
  const n = BigInt(m[1].replace(/_/g, ""));
  return m[2] ? n * COIN : n;
}

describe("each network's parameters are the ones in params.rs", () => {
  const src = repoText("crates/ltr-consensus/src/params.rs");
  const block = (from: string, to: string) => {
    const a = src.indexOf(from);
    const b = src.indexOf(to, a);
    if (a < 0 || b < 0) throw new Error(`${from} not found in params.rs`);
    return src.slice(a, b);
  };
  const nets: [string, MonetaryParams, string][] = [
    ["main", MAIN, block("Network::Main => NetDef {", "Network::Devnet => NetDef {")],
    ["devnet", DEVNET, block("Network::Devnet => NetDef {", "Network::Regtest => NetDef {")],
    ["regtest", REGTEST, block("Network::Regtest => NetDef {", "pub fn genesis_coinbase")],
  ];
  const fields = (p: MonetaryParams): [string, bigint][] => [
    ["initial_subsidy", p.initialSubsidy],
    ["halving_interval", p.halvingInterval],
    ["launch_free_blocks", p.launchFreeBlocks],
    ["launch_half_life", BigInt(p.launchHalfLife)],
    ["launch_until", BigInt(p.launchUntil)],
    ["spacing", BigInt(p.targetSpacing)],
    ["half_life", BigInt(p.asertHalfLife)],
    ["coinbase_maturity", BigInt(p.coinbaseMaturity)],
    ["max_block_weight", BigInt(p.maxBlockWeight)],
  ];

  it.each(nets)("%s", (_name, p, def) => {
    for (const [field, value] of fields(p)) expect(paramsField(def, field), field).toBe(value);
  });

  it("COIN and MAX_MONEY match ltr-primitives", () => {
    const amount = repoText("crates/ltr-primitives/src/amount.rs");
    expect(amount).toContain("pub const COIN: u64 = 100_000_000;");
    expect(amount).toContain("pub const MAX_MONEY: u64 = 21_000_000 * COIN;");
    expect(MAX_MONEY).toBe(2_100_000_000_000_000n);
  });
});

describe("the schedule", () => {
  it("sums to the figure in params.rs and the SPEC, exactly", () => {
    expect(totalSupply()).toBe(2_097_839_472_700_000n);
    expect(formatLtr(totalSupply())).toBe("20,978,394.727");
    expect(repoText("crates/ltr-consensus/src/params.rs")).toContain("2_097_839_472_700_000");
    const spec = repoText("docs/SPEC.md");
    expect(spec).toContain("2,097,839,472,700,000");
    expect(spec).toContain("20,978,394.727");
    expect(totalSupply()).toBeLessThanOrEqual(MAX_MONEY);
  });

  it("gives the devnet and regtest totals of the Rust test (same algorithm, other parameters)", () => {
    expect(totalSupply(DEVNET)).toBe(2_099_999_472_700_000n);
    expect(totalSupply(REGTEST)).toBe(2_099_994_997_690_000n);
  });

  it("pays nothing in the free period, then the schedule (as the Rust tests)", () => {
    const h = MAIN.halvingInterval;
    expect(subsidy(0n)).toBe(5n * COIN);
    expect(subsidy(1n)).toBe(0n);
    expect(subsidy(4_320n)).toBe(0n);
    expect(subsidy(4_321n)).toBe(5n * COIN);
    expect(subsidy(h - 1n)).toBe(5n * COIN);
    expect(subsidy(h)).toBe((5n * COIN) / 2n);
    expect(subsidy(h * 29n - 1n)).toBe(1n);
    expect(subsidy(h * 29n)).toBe(0n);
    expect(subsidy(2n ** 32n - 1n)).toBe(0n);
    let issued = 0n;
    for (let x = 1n; x <= 10_000n; x++) issued += subsidy(x);
    expect(issued).toBe((10_000n - 4_320n) * 5n * COIN);
  });

  it("leaves out height 0, which the genesis block never claims", () => {
    // The genesis output is worth 0 ([GEN-1]), so subsidy(0) is never issued.
    expect(repoText("docs/SPEC.md")).toMatch(/\*\*\[GEN-1\]\*\*[^*]*one data-carrier output\s+of value 0/);
    let byEra = 0n;
    for (const e of eras()) byEra += (e.lastHeight - e.firstHeight + 1n) * e.subsidy;
    expect(byEra - MAIN.launchFreeBlocks * MAIN.initialSubsidy).toBe(totalSupply());
    let all = 0n;
    for (let i = 0n; i < 64n; i++) all += DEVNET.halvingInterval * (DEVNET.initialSubsidy >> i);
    expect(totalSupply(DEVNET)).toBe(all - DEVNET.initialSubsidy);
  });

  it("halves 5 × 10^8 exactly eight times before it is odd", () => {
    expect(oddAfterHalvings()).toBe(8);
    expect(MAIN.initialSubsidy >> 8n).toBe(1_953_125n);
    expect(oddAfterHalvings(REGTEST)).toBe(9); // 50 × 10^8 = 2^9 × 9,765,625
  });

  it("takes the full-block estimate from ADR 0011 for main's weight", () => {
    expect(FULL_BLOCK_ESTIMATE.weight).toBe(MAIN.maxBlockWeight);
    const adr = repoText("docs/adr/0011-one-minute-blocks.md");
    expect(adr).toContain(
      `At ${formatInt(FULL_BLOCK_ESTIMATE.weight)} WU: about ${FULL_BLOCK_ESTIMATE.payments} single-input payments a block`,
    );
    expect(adr).toContain(`about ${FULL_BLOCK_ESTIMATE.gbPerYear} GB a year when every`);
  });

  it("has 29 eras with a subsidy, the last ending at height 60,900,000 (ADR 0011)", () => {
    const all = eras();
    expect(all).toHaveLength(29);
    // Height 0 is the genesis block: its only output is worth 0 ([GEN-1]), so the first era starts at 1.
    expect(all[0]).toEqual({ index: 0, firstHeight: 1n, lastHeight: 2_099_999n, subsidy: 500_000_000n });
    expect(all[1]).toEqual({ index: 1, firstHeight: 2_100_000n, lastHeight: 4_199_999n, subsidy: 250_000_000n });
    const last = all[28];
    expect(last?.subsidy).toBe(1n);
    expect(last?.lastHeight).toBe(60_899_999n);
    expect(repoText("docs/adr/0011-one-minute-blocks.md")).toContain("60,900,000");
  });
});

describe("formatting", () => {
  it("groups thousands", () => {
    expect(formatInt(0n)).toBe("0");
    expect(formatInt(999)).toBe("999");
    expect(formatInt(2_100_000n)).toBe("2,100,000");
    expect(formatInt(-1234n)).toBe("-1,234");
  });

  it("prints LTR exactly, without trailing zeros", () => {
    expect(formatLtr(0n)).toBe("0");
    expect(formatLtr(1n)).toBe("0.00000001");
    expect(formatLtr(5n * COIN)).toBe("5");
    expect(formatLtr(976_562n)).toBe("0.00976562");
    expect(formatLtr(4_320n * 5n * COIN)).toBe("21,600");
    expect(formatLtr(-150_000_000n)).toBe("-1.5");
  });
});
