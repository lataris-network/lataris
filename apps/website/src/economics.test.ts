// The figures of Monetary policy's "What a payment weighs and pays" against scripts/economics.py, which
// computes the same tables independently (and checks its own parameters against params.rs and the SPEC).
// The script runs here, as the other tests read the repository's files here: a changed parameter or formula
// on either side fails this test.
import { formatNumber } from "@ltr/ui-kit";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  blocksPerDay,
  blocksPerYear,
  capacity,
  coinbaseWeight,
  ENCODING,
  eraRows,
  feeParity,
  formatPctX10000,
  issuedThrough,
  MEASURED_BLOCK,
  measuredBlockRest,
  NODE,
  p2pqhPayment,
  ratioX10000,
  WALLET_DEFAULT_MAX_FEE_RATE,
} from "./economics";
import { MAIN, totalSupply } from "./monetary";
import { htmlText, pageText } from "./render.test-helpers";
import { REPO, repoText } from "./repo.test-helpers";

type Json = Record<string, unknown>;

const SCRIPT = fileURLToPath(new URL("scripts/economics.py", REPO));

/** `python3 -I scripts/economics.py --json`, parsed. Exact integers arrive as decimal strings. */
function script(): Json {
  const out = execFileSync("python3", ["-I", SCRIPT, "--json"], { encoding: "utf8", timeout: 60_000 });
  return JSON.parse(out) as Json;
}

const py = script();
const at = <T>(path: string): T => path.split(".").reduce<unknown>((o, k) => (o as Json)[k], py) as T;
const big = (s: unknown) => BigInt(s as string);
const num = (s: unknown) => Number(s as string);

/** Equal to within `rel` of the larger, for floating-point figures computed the same way in both languages. */
function close(a: number, b: number, rel = 1e-9) {
  expect(Math.abs(a - b), `${a} vs ${b}`).toBeLessThanOrEqual(rel * Math.max(Math.abs(a), Math.abs(b)));
}

describe("the parameters are the same on both sides", () => {
  it("takes main's values (which monetary.test.ts checks against params.rs)", () => {
    const p = at<Json>("params");
    expect(num(p.spacing)).toBe(MAIN.targetSpacing);
    expect(big(p.initial_subsidy)).toBe(MAIN.initialSubsidy);
    expect(big(p.halving_interval)).toBe(MAIN.halvingInterval);
    expect(big(p.launch_free_blocks)).toBe(MAIN.launchFreeBlocks);
    expect(num(p.max_block_weight)).toBe(MAIN.maxBlockWeight);
    expect(big(p.total_supply)).toBe(totalSupply());
    expect(big(p.blocks_per_day)).toBe(blocksPerDay());
    expect(big(p.blocks_per_year)).toBe(blocksPerYear());
    expect(issuedThrough(1n << 40n)).toBe(totalSupply());
  });

  it("takes the encoding from the SPEC and ltr-primitives", () => {
    const spec = repoText("docs/SPEC.md");
    const e = ENCODING;
    expect(spec).toContain(
      `| 0x01 | P2PQH | ${e.p2pqhProgramBytes} bytes: \`TaggedHash("LTR/p2pqh", pk)\` | \`[pk (${e.mldsaPublicKeyBytes} B), sig (${e.mldsaSignatureBytes} B)]\` |`,
    );
    expect(spec).toContain(`TxIn       = prevout: OutPoint ‖ sequence: u32                      (${e.txInBytes} bytes)`);
    expect(spec).toContain("version: u32");
    expect(spec).toContain("lock_time: u64");
    expect(spec).toContain("TxOut      = value: u64 ‖ lock: OutputLock");
    expect(spec).toContain("OutputLock = version: u8 ‖ program: Bytes");
    expect(spec).toContain(`4 × (${e.headerBytes} + len(CompactSize(tx count)))`);
    expect(repoText("crates/ltr-primitives/src/block.rs")).toContain(`pub const HEADER_SIZE: usize = ${e.headerBytes};`);
  });

  it("takes the wallet's default fee-rate cap from ltr-wallet", () => {
    expect(repoText("crates/ltr-wallet/src/fees.rs")).toContain(
      `pub const DEFAULT_MAX_FEE_RATE: u64 = ${WALLET_DEFAULT_MAX_FEE_RATE};`,
    );
    expect(WALLET_DEFAULT_MAX_FEE_RATE).toBe(num(at<Json>("wallet_cap").rate));
  });

  it("takes the node's block building from ltr-node and the coinbase limit from ltr-primitives", () => {
    const mining = repoText("crates/ltr-node/src/mining.rs");
    expect(mining).toContain(
      `pub const COINBASE_WEIGHT_RESERVE: u64 = ${NODE.coinbaseWeightReserve.toLocaleString("en-US").replace(/,/g, "_")};`,
    );
    expect(mining).toContain(".saturating_sub(COINBASE_WEIGHT_RESERVE);");
    expect(mining).toContain("select_for_block(budget)");
    const lib = repoText("crates/ltr-node/src/lib.rs");
    expect(lib).toContain("let mut extra = template.height.to_le_bytes().to_vec();");
    expect(lib).toContain("extra.extend_from_slice(&i.to_le_bytes());");
    expect(NODE.generateExtraBytes).toBe(4 + 4); // height: u32, counter: u32
    expect(repoText("crates/ltr-primitives/src/transaction.rs")).toContain(
      `pub const MAX_COINBASE_DATA_LEN: usize = ${ENCODING.maxCoinbaseDataBytes};`,
    );
  });

  it("takes the measured block from the record that reports it", () => {
    expect(repoText("docs/adr/0011-one-minute-blocks.md")).toContain(
      `${MEASURED_BLOCK.payments} real ML-DSA payments: ${MEASURED_BLOCK.weight.toLocaleString("en-US")} WU`,
    );
  });
});

describe("the monetary tables match scripts/economics.py exactly", () => {
  it("issuance by era", () => {
    const rows = at<Json[]>("eras");
    const ts = eraRows();
    expect(ts).toHaveLength(rows.length);
    rows.forEach((r, i) => {
      const t = ts[i];
      expect(t?.era).toBe(num(r.era));
      expect(t?.firstHeight).toBe(big(r.first_height));
      expect(t?.lastHeight).toBe(big(r.last_height));
      expect(t?.subsidy).toBe(big(r.subsidy));
      expect(t?.issued).toBe(big(r.issued));
      expect(t?.cumulative).toBe(big(r.cumulative));
      expect(t?.shareX10000).toBe(big(r.share_x10000));
      expect(t?.startYearX10).toBe(big(r.start_year_x10));
      expect(t?.endYearX10).toBe(big(r.end_year_x10));
    });
    expect(ts.reduce((s, e) => s + e.issued, 0n)).toBe(totalSupply());
  });

  it("a payment's weight, the capacity and the fees", () => {
    const pay = at<Json>("payment");
    const t = p2pqhPayment();
    expect(t.baseBytes).toBe(num(pay.base_bytes));
    expect(t.witnessBytes).toBe(num(pay.witness_bytes));
    expect(t.weight).toBe(num(pay.weight));
    expect(t.vsize).toBe(num(pay.vsize));
    expect(measuredBlockRest()).toBe(num(pay.measured_block_rest));

    const cap = at<Json>("capacity");
    const c = capacity();
    expect(c.paymentsPerBlock).toBe(num(cap.payments_per_block));
    expect(c.nodeReserve).toBe(num(cap.node_reserve));
    expect(c.nodeBudget).toBe(num(cap.node_budget));
    expect(c.nodeUnused).toBe(num(cap.node_unused));
    expect(c.consensusPaymentsPerBlock).toBe(num(cap.consensus_payments_per_block));
    expect(c.upperBound).toBe(num(cap.upper_bound));
    expect(c.overhead).toBe(num(cap.overhead));
    expect(c.coinbaseWeight).toBe(num(cap.coinbase_weight));
    expect(c.coinbaseWeightMax).toBe(num(cap.coinbase_weight_max));
    expect(c.consensusMaxCoinbase).toBe(num(cap.consensus_max_coinbase));
    expect(c.paymentsPerDay).toBe(big(cap.payments_per_day));
    expect(c.paymentsPerHour).toBe(num(cap.payments_per_hour));
    close(c.paymentsPerSecond, cap.payments_per_second as number);
    expect(c.consensusPaymentsPerDay).toBe(big(cap.consensus_payments_per_day));

    expect(feeParity()).toEqual(
      at<Json[]>("fee_parity").map((f) => ({ era: num(f.era), subsidy: big(f.subsidy), rate: big(f.rate) })),
    );
  });
});

describe("the weights, and the block the node builds", () => {
  it("the weight of a payment is exactly what ADR 0011's measured block implies", () => {
    // Node::generate mined that block, so it weighed its payments, its header and count, and a coinbase with
    // one output and an 8-byte extra: exactly. A payment weight off by 1 WU leaves 266 WU more or less.
    const rest = measuredBlockRest();
    expect(rest).toBe(coinbaseWeight(NODE.generateExtraBytes));
    expect(rest).toBeGreaterThanOrEqual(coinbaseWeight(0));
    expect(rest).toBeLessThanOrEqual(coinbaseWeight(ENCODING.maxCoinbaseDataBytes));
    expect([coinbaseWeight(0), coinbaseWeight(8), coinbaseWeight(100)]).toEqual([386, 394, 486]);
  });

  it("a block the node builds is what its template allows, and is valid", () => {
    const c = capacity();
    const w = p2pqhPayment().weight;
    // mining.rs template(): transactions other than the coinbase fill at most max weight − the reserve.
    expect(c.paymentsPerBlock * w).toBeLessThanOrEqual(MAIN.maxBlockWeight - NODE.coinbaseWeightReserve);
    expect((c.paymentsPerBlock + 1) * w).toBeGreaterThan(MAIN.maxBlockWeight - NODE.coinbaseWeightReserve);
    expect(c.overhead + c.coinbaseWeightMax + c.paymentsPerBlock * w).toBeLessThanOrEqual(MAIN.maxBlockWeight);
    // The consensus ceiling: that many fit with a coinbase of consensusMaxCoinbase, and not with 1 WU more.
    expect(c.overhead + c.consensusMaxCoinbase + c.consensusPaymentsPerBlock * w).toBe(MAIN.maxBlockWeight);
    expect(c.consensusPaymentsPerBlock).toBeLessThanOrEqual(c.upperBound);
  });

  it("Monetary policy states the payment, the capacity as the node builds it and the fees that match the subsidy", () => {
    const text = pageText("/monetary-policy");
    const pay = p2pqhPayment();
    const c = capacity();
    const parity = feeParity()[0];
    // Numbers as the kit groups them (GROUP_SEPARATOR), read as the page's text.
    const n = (x: number | bigint) => htmlText(formatNumber(x));
    expect(text).toContain(`weighs ${n(pay.weight)} weight units`);
    expect(text).toContain(`(${n(pay.vsize)} vB)`);
    expect(text).toContain(`${c.paymentsPerBlock}, as the node builds it, about ${n(c.paymentsPerDay)} a day`);
    expect(parity?.era).toBe(0);
    expect(text).toContain(`${n(parity?.rate ?? 0n)} base units per vB, with every block full of ordinary payments`);
  });

  it("docs/ECONOMICS.md shows every table and figure the script computes", () => {
    // --check-doc exits non-zero, naming what differs, unless the document matches.
    const out = execFileSync("python3", ["-I", SCRIPT, "--check-doc"], { encoding: "utf8", timeout: 60_000 });
    expect(out).toContain("every table and figure matches");
  });

  it("formats", () => {
    expect(formatPctX10000(2491n)).toBe("24.91 %");
    expect(formatPctX10000(10000n)).toBe("100.00 %");
    expect(formatPctX10000(ratioX10000(1n, 3n))).toBe("33.33 %");
  });
});
