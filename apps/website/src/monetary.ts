// Each network's monetary parameters, as crates/ltr-consensus/src/params.rs sets them (SPEC §6.1,
// [SUBSIDY-1], ADR 0011, ADR 0013), and the schedule computed from them exactly, in integers. The unit tests
// read params.rs and the SPEC and fail if any figure here drifts from them. Pages take every parameter from
// here (or from networks.ts) rather than typing it in; figures.test.ts fails on a typed-in copy.

/** Base units in one LTR (SPEC §0). */
export const COIN = 100_000_000n;
/** The largest amount any output or transaction may carry, in base units (SPEC §0, [TX-4]). */
export const MAX_MONEY = 21_000_000n * COIN;

export interface MonetaryParams {
  /** Subsidy of the first era, in base units. */
  initialSubsidy: bigint;
  /** Blocks between halvings. */
  halvingInterval: bigint;
  /** Blocks 1 to this height pay no subsidy. */
  launchFreeBlocks: bigint;
  /** ASERT half-life before `launchUntil`, in seconds. */
  launchHalfLife: number;
  /** ASERT re-anchors at this height and uses the normal half-life after it. */
  launchUntil: number;
  /** Target seconds between blocks. */
  targetSpacing: number;
  /** ASERT half-life after the launch period, in seconds. */
  asertHalfLife: number;
  /** Blocks before a coinbase output may be spent. */
  coinbaseMaturity: number;
  /** Maximum block weight, in weight units. */
  maxBlockWeight: number;
}

export const MAIN: MonetaryParams = {
  initialSubsidy: 5n * COIN,
  halvingInterval: 2_100_000n,
  launchFreeBlocks: 4_320n,
  launchHalfLife: 3_600,
  launchUntil: 43_200,
  targetSpacing: 60,
  asertHalfLife: 172_800,
  coinbaseMaturity: 1_000,
  maxBlockWeight: 800_000,
};

/** The devnet: main's subsidy, halving and weight, 30-second blocks, no launch period. */
export const DEVNET: MonetaryParams = {
  initialSubsidy: 5n * COIN,
  halvingInterval: 2_100_000n,
  launchFreeBlocks: 0n,
  launchHalfLife: 1_800,
  launchUntil: 0,
  targetSpacing: 30,
  asertHalfLife: 1_800,
  coinbaseMaturity: 100,
  maxBlockWeight: 800_000,
};

/** Regtest: a fast schedule for tests, blocks mined on demand. */
export const REGTEST: MonetaryParams = {
  initialSubsidy: 50n * COIN,
  halvingInterval: 210_000n,
  launchFreeBlocks: 0n,
  launchHalfLife: 172_800,
  launchUntil: 0,
  targetSpacing: 600,
  asertHalfLife: 172_800,
  coinbaseMaturity: 100,
  maxBlockWeight: 16_000_000,
};

/** What ADR 0011 (amendment 1) estimates for a full block of main's weight: single-input payments in it, and
 * the chain's growth in GB a year if every block were full. A unit test checks the ADR says this for
 * `MAIN.maxBlockWeight`, so a new weight fails the test until the estimate is redone. */
export const FULL_BLOCK_ESTIMATE = { weight: 800_000, payments: 137, gbPerYear: 380 } as const;

/** The block subsidy at `height`, in base units ([SUBSIDY-1]). */
export function subsidy(height: bigint, p: MonetaryParams = MAIN): bigint {
  if (height >= 1n && height <= p.launchFreeBlocks) return 0n;
  const halvings = height / (p.halvingInterval > 0n ? p.halvingInterval : 1n);
  if (halvings >= 64n) return 0n;
  return p.initialSubsidy >> halvings;
}

/** The most that can ever be issued: params.rs `total_supply` and the SPEC's figure ([SUBSIDY-1]). The sum of
 * the subsidy over all eras, less the free period and less height 0, the genesis block, whose only output is
 * worth 0 ([GEN-1]). */
export function totalSupply(p: MonetaryParams = MAIN): bigint {
  let sum = 0n;
  for (let i = 0n; i < 64n; i++) sum += p.halvingInterval * (p.initialSubsidy >> i);
  const unpaid = p.launchFreeBlocks + 1n; // the free period and the genesis height
  return sum - unpaid * p.initialSubsidy;
}

/** After how many halvings the initial subsidy is odd, so that later halvings round down. */
export function oddAfterHalvings(p: MonetaryParams = MAIN): number {
  let n = 0;
  for (let s = p.initialSubsidy; s > 0n && s % 2n === 0n; s /= 2n) n++;
  return n;
}

export interface Era {
  index: number;
  firstHeight: bigint;
  lastHeight: bigint;
  /** Subsidy per block in this era (outside the free period), in base units. */
  subsidy: bigint;
}

/** The eras with a non-zero subsidy. The first starts at height 1: height 0 is the genesis block, which
 * pays nothing ([GEN-1]). */
export function eras(p: MonetaryParams = MAIN): Era[] {
  const out: Era[] = [];
  for (let i = 0; i < 64; i++) {
    const s = p.initialSubsidy >> BigInt(i);
    if (s === 0n) break;
    const first = i === 0 ? 1n : BigInt(i) * p.halvingInterval;
    out.push({ index: i, firstHeight: first, lastHeight: BigInt(i + 1) * p.halvingInterval - 1n, subsidy: s });
  }
  return out;
}

/** An integer with thousands separators: 2100000 → "2,100,000". */
export function formatInt(n: bigint | number): string {
  const s = (typeof n === "bigint" ? n : BigInt(Math.trunc(n))).toString();
  const neg = s.startsWith("-");
  const digits = neg ? s.slice(1) : s;
  const grouped = digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return neg ? `-${grouped}` : grouped;
}

/** Base units as LTR, exact, without trailing zeros: 2097839472700000 → "20,978,394.727". */
export function formatLtr(units: bigint): string {
  const neg = units < 0n;
  const abs = neg ? -units : units;
  const whole = abs / COIN;
  const frac = (abs % COIN).toString().padStart(8, "0").replace(/0+$/, "");
  return `${neg ? "-" : ""}${formatInt(whole)}${frac ? `.${frac}` : ""}`;
}

const SECONDS_PER_YEAR = 365.25 * 86_400;

/** Roughly how many years `blocks` take at the target spacing. */
export function yearsFor(blocks: bigint, p: MonetaryParams = MAIN): number {
  return (Number(blocks) * p.targetSpacing) / SECONDS_PER_YEAR;
}

/** Roughly how many days `blocks` take at the target spacing. */
export function daysFor(blocks: bigint | number, p: MonetaryParams = MAIN): number {
  return (Number(blocks) * p.targetSpacing) / 86_400;
}

/** Roughly how many hours `blocks` take at the target spacing. */
export function hoursFor(blocks: bigint | number, p: MonetaryParams = MAIN): number {
  return (Number(blocks) * p.targetSpacing) / 3_600;
}
