// What a payment weighs, what a block holds and what fees would match the subsidy (Monetary policy), from
// main's parameters (monetary.ts, checked against params.rs) and the SPEC's encoding, with the same formulas
// as scripts/economics.py. economics.test.ts runs that script and compares every figure. Amounts and
// weights are exact (bigint where they can grow large).

import { MAIN, type MonetaryParams } from "./monetary";

/** The encoding (SPEC §2, §3, [LOCK-2], [BLK-4]); economics.test.ts checks each against the SPEC. */
export const ENCODING = {
  headerBytes: 120,
  txVersionBytes: 4,
  txLockTimeBytes: 8,
  txInBytes: 40,
  txOutValueBytes: 8,
  lockVersionBytes: 1,
  p2pqhProgramBytes: 32,
  mldsaPublicKeyBytes: 1_952,
  mldsaSignatureBytes: 3_309,
  /** [TX-6]: the most bytes the coinbase's one witness item carries (ltr-primitives `MAX_COINBASE_DATA_LEN`). */
  maxCoinbaseDataBytes: 100,
} as const;

/** How the reference node builds blocks (crates/ltr-node). economics.test.ts checks both against the code. */
export const NODE = {
  /** mining.rs `COINBASE_WEIGHT_RESERVE`: template() fills at most max_block_weight minus this with
   * transactions other than the coinbase (getblocktemplate, regtest generate and ltr-miner all use it). */
  coinbaseWeightReserve: 8_000,
  /** Node::generate's coinbase extra: the height (u32) and a counter (u32), lib.rs. */
  generateExtraBytes: 8,
} as const;

/** The wallet's default fee-rate cap, units/vB (crates/ltr-wallet/src/fees.rs `DEFAULT_MAX_FEE_RATE`). */
export const WALLET_DEFAULT_MAX_FEE_RATE = 100;

/** ADR 0011's propagation measurement: one block of real 1-input, 2-output ML-DSA payments. */
export const MEASURED_BLOCK = { payments: 266, weight: 1_549_006 } as const;

/** The coinbase assumed for the consensus ceiling: one P2PQH output and a witness item of this many bytes,
 * as Node::generate's (so as in ADR 0011's measured block). */
const COINBASE_EXTRA_BYTES = NODE.generateExtraBytes;

const SECONDS_PER_YEAR = 31_557_600; // 365.25 days

export function blocksPerDay(p: MonetaryParams = MAIN): bigint {
  return BigInt(Math.floor(86_400 / p.targetSpacing));
}

export function blocksPerYear(p: MonetaryParams = MAIN): bigint {
  return BigInt(Math.floor(SECONDS_PER_YEAR / p.targetSpacing));
}

/** Units issued by blocks 0..h. Height 0, the genesis block, issues nothing ([GEN-1]). */
export function issuedThrough(h: bigint, p: MonetaryParams = MAIN): bigint {
  if (h < 1n) return 0n;
  let total = 0n;
  const hi = p.halvingInterval;
  for (let n = 0n; n < 64n && n * hi <= h; n++) {
    const first = n === 0n ? 1n : n * hi;
    const last = h < (n + 1n) * hi - 1n ? h : (n + 1n) * hi - 1n;
    total += (last - first + 1n) * (p.initialSubsidy >> n);
  }
  const free = h < p.launchFreeBlocks ? h : p.launchFreeBlocks;
  return total - free * p.initialSubsidy;
}

/** num / den × 10,000, rounded half up: a percentage to two decimals, as an integer. */
export function ratioX10000(num: bigint, den: bigint): bigint {
  return (2n * num * 10_000n + den) / (2n * den);
}

/** num / den to tenths, rounded half up. */
function tenths(num: bigint, den: bigint): bigint {
  return (2n * num * 10n + den) / (2n * den);
}

export interface EraRow {
  era: number;
  firstHeight: bigint;
  lastHeight: bigint;
  subsidy: bigint;
  issued: bigint;
  cumulative: bigint;
  shareX10000: bigint;
  startYearX10: bigint;
  endYearX10: bigint;
}

export function eraRows(p: MonetaryParams = MAIN, total: bigint = issuedThrough(1n << 40n, p)): EraRow[] {
  const out: EraRow[] = [];
  const hi = p.halvingInterval;
  const perYear = blocksPerYear(p);
  for (let n = 0; n < 64; n++) {
    const s = p.initialSubsidy >> BigInt(n);
    if (s === 0n) break;
    const first = n === 0 ? 1n : BigInt(n) * hi;
    const last = BigInt(n + 1) * hi - 1n;
    const cumulative = issuedThrough(last, p);
    out.push({
      era: n,
      firstHeight: first,
      lastHeight: last,
      subsidy: s,
      issued: cumulative - issuedThrough(first - 1n, p),
      cumulative,
      shareX10000: ratioX10000(cumulative, total),
      startYearX10: tenths(first, perYear),
      endYearX10: tenths(last + 1n, perYear),
    });
  }
  return out;
}

export function compactSizeLen(n: number): number {
  return n < 0xfd ? 1 : n <= 0xffff ? 3 : n <= 0xffff_ffff ? 5 : 9;
}

const P2PQH_OUT_BYTES =
  ENCODING.txOutValueBytes + ENCODING.lockVersionBytes + compactSizeLen(ENCODING.p2pqhProgramBytes) + ENCODING.p2pqhProgramBytes;

/** The node's coinbase (mining.rs coinbase()): one input, one P2PQH output, one witness item of `extra` bytes. */
export function coinbaseWeight(extra: number): number {
  const e = ENCODING;
  const base =
    e.txVersionBytes + compactSizeLen(1) + e.txInBytes + compactSizeLen(1) + P2PQH_OUT_BYTES + e.txLockTimeBytes;
  return 4 * base + compactSizeLen(1) + compactSizeLen(extra) + extra;
}

export interface PaymentSize {
  baseBytes: number;
  witnessBytes: number;
  weight: number;
  vsize: number;
}

/** A payment spending `inputs` P2PQH outputs to `outputs` P2PQH outputs, by the SPEC's encoding ([TX-2]). */
export function p2pqhPayment(inputs = 1, outputs = 2): PaymentSize {
  const e = ENCODING;
  const outBytes = P2PQH_OUT_BYTES;
  const baseBytes =
    e.txVersionBytes +
    compactSizeLen(inputs) +
    inputs * e.txInBytes +
    compactSizeLen(outputs) +
    outputs * outBytes +
    e.txLockTimeBytes;
  const oneWitness =
    compactSizeLen(2) +
    compactSizeLen(e.mldsaPublicKeyBytes) +
    e.mldsaPublicKeyBytes +
    compactSizeLen(e.mldsaSignatureBytes) +
    e.mldsaSignatureBytes;
  const weight = 4 * baseBytes + inputs * oneWitness;
  return { baseBytes, witnessBytes: inputs * oneWitness, weight, vsize: Math.ceil(weight / 4) };
}

/** ADR 0011's measured block less its payments at the computed weight and its header and count: its coinbase. */
export function measuredBlockRest(): number {
  const m = MEASURED_BLOCK;
  return m.weight - m.payments * p2pqhPayment().weight - 4 * (ENCODING.headerBytes + compactSizeLen(m.payments + 1));
}

export interface Capacity {
  /** In a full block as the reference node builds it; every "full block" figure uses this. */
  paymentsPerBlock: number;
  nodeReserve: number;
  /** What the node's template fills with transactions other than the coinbase. */
  nodeBudget: number;
  nodeUnused: number;
  /** The consensus ceiling, after the header, the transaction count and the assumed coinbase. */
  consensusPaymentsPerBlock: number;
  upperBound: number;
  overhead: number;
  coinbaseWeight: number;
  /** The heaviest one-output coinbase the node builds (the most extra data [TX-6] allows). */
  coinbaseWeightMax: number;
  /** The heaviest coinbase with which consensusPaymentsPerBlock payments still fit. */
  consensusMaxCoinbase: number;
  paymentsPerDay: bigint;
  paymentsPerHour: number;
  paymentsPerSecond: number;
  consensusPaymentsPerDay: bigint;
}

/** 1-input, 2-output payments in a full block: as the node builds it (its template leaves
 * NODE.coinbaseWeightReserve for the header and coinbase), and the consensus ceiling. */
export function capacity(p: MonetaryParams = MAIN): Capacity {
  const w = p2pqhPayment().weight;
  const limit = p.maxBlockWeight;
  const cb = coinbaseWeight(COINBASE_EXTRA_BYTES);
  const overheadFor = (n: number) => 4 * (ENCODING.headerBytes + compactSizeLen(n + 1));
  let n = Math.floor(limit / w);
  while (n > 0 && overheadFor(n) + cb + n * w > limit) n--;
  const budget = limit - NODE.coinbaseWeightReserve;
  const node = Math.floor(budget / w);
  return {
    paymentsPerBlock: node,
    nodeReserve: NODE.coinbaseWeightReserve,
    nodeBudget: budget,
    nodeUnused: budget - node * w,
    consensusPaymentsPerBlock: n,
    upperBound: Math.floor(limit / w),
    overhead: overheadFor(n),
    coinbaseWeight: cb,
    coinbaseWeightMax: coinbaseWeight(ENCODING.maxCoinbaseDataBytes),
    consensusMaxCoinbase: limit - overheadFor(n) - n * w,
    paymentsPerDay: BigInt(node) * blocksPerDay(p),
    paymentsPerHour: node * Math.floor(3_600 / p.targetSpacing),
    paymentsPerSecond: node / p.targetSpacing,
    consensusPaymentsPerDay: BigInt(n) * blocksPerDay(p),
  };
}

/** For the first eras: the fee rate (units/vB, rounded up) at which full blocks of 1-input, 2-output payments
 * would pay as much in fees as the subsidy. */
export function feeParity(p: MonetaryParams = MAIN): { era: number; subsidy: bigint; rate: bigint }[] {
  const perBlock = BigInt(p2pqhPayment().vsize * capacity(p).paymentsPerBlock);
  return eraRows(p)
    .slice(0, 8)
    .map((e) => ({ era: e.era, subsidy: e.subsidy, rate: (e.subsidy + perBlock - 1n) / perBlock }));
}

// ---- Formatting -----------------------------------------------------------------------------------

/** A ×10,000 integer as a percentage with two decimals: 2491n → "24.91 %". */
export function formatPctX10000(x: bigint): string {
  return `${x / 100n}.${(x % 100n).toString().padStart(2, "0")} %`;
}
