# ADR 0011: One-minute blocks, with the supply and the bandwidth per hour unchanged
Status: **proposed** (2026-12-06). One-minute blocks are chosen. The ADR becomes accepted when the SPEC
change, the vectors and the orphan-rate measurement below are done. It depends on compact block relay
(ADR 0012).

**Decision.**

| Parameter | Before (main) | After (main) |
|---|---|---|
| Target block time `T` ([DIFF-1], §6.1) | 600 s | **60 s** |
| ASERT half-life `L` | 172,800 s (2 days) | 172,800 s (unchanged: it is a time, not a block count) |
| Subsidy ([SUBSIDY-1]) | `(50 × 10^8) >> (h / 210_000)` | **`(5 × 10^8) >> (h / 2_100_000)`** |
| Coinbase maturity ([BLK-10]) | 100 blocks (about 16.7 h) | **1,000 blocks** (about 16.7 h, the same time) |
| Max block weight ([BLK-4]) | 16,000,000 WU | **800,000 WU** (half the weight per hour; amendment 1) |
| Max standard transaction ([POL-2]) | 400,000 WU | 400,000 WU (a quarter of a block; reviewed with the measurement) |
| MTP window ([BLK-7]) | 11 blocks | 11 blocks |
| Future-time limit ([BLK-8]) | 7,200 s | 7,200 s |

The subsidy schedule, the maturity and the weight limit become per-network parameters in §6.1
(`initial_subsidy`, `halving_interval`, `coinbase_maturity`, `max_block_weight`). The genesis blocks do not
change: none of these values is in a block header or the genesis coinbase.

| Network | Changes |
|---|---|
| Devnet (30 s blocks) | Takes the new subsidy and halving, but keeps a maturity of 100 blocks. 1,000 blocks at 30 s would be 8 h, and the devnet check would stop being practical |
| Regtest | Unchanged: 600 s, 50 LTR halving every 210,000, maturity 100, weight 16,000,000. Tests still mine 101 blocks of 50, and the rule vectors stay valid. Main's values are tested by the parameter tests and the consensus vectors |

**The supply is still 21 million, computed exactly.**
- The sum over all eras of `2,100,000 × ((5 × 10^8) >> n)` is **2,099,999,972,700,000 units**, that is
  20,999,999.727 LTR. That is below `MAX_MONEY` (21,000,000 × 10^8).
  - The schedule before this change, `(50 × 10^8) >> (h / 210_000)`, sums to 20,999,999.9769 LTR. The
    difference comes from the integer shifts: 5 × 10^8 becomes odd after 8 halvings (50 × 10^8 after 9),
    so more is rounded away.
- Halvings come every 2,100,000 minutes, about 4.0 years.
- The last era with a non-zero subsidy ends at height 60,900,000, after about 116 years.
- A test in Rust and in the Python reference sums the schedule and checks this exact figure.

**Why.**
- *Payments.* A first confirmation in about a minute is what people expect at a counter. Lataris gives
  it on the base layer, not by waiting for payment channels.
- *Same security budget per hour.* Hash rate buys security per unit of time, not per block. Ten one-minute
  blocks carry the work of one ten-minute block at the same hash rate. So a count of confirmations is read as
  time of work, never as a bare number of blocks. The wallet's confirmation meter shows:

  | Confirmations | Work behind the payment | Fit for |
  |---|---|---|
  | 1 | about 1 min | small payments, a coffee |
  | 10 | about 10 min | everyday amounts |
  | 60 | about 1 hour | large amounts (never "final": see ADR 0014) |

- *Same node cost.* With weight per block a tenth of before, a node carries the same bytes per hour.
  That is about 4–5 single-input payments a second. ML-DSA-65 witnesses are about 5.3 KB, so the
  limit is set by bandwidth, not by a target number.
- *Why maturity is a time.* Maturity protects against coinbases lost in a reorg. Reorg depth grows with
  time, not with the number of blocks, so the guard stays at about 16.7 hours.

**Risks and how they are handled.**
- *Stale blocks.* A block that takes `d` seconds to reach the miners is orphaned with probability of about
  `1 − e^(−d/T)`.
  - With `T = 60` s, a 2 s spread gives about 3.3%; with `T = 600` s it was 0.3%.
  - Compact block relay (ADR 0012) brings `d` down to well under a second when peers already have the
    transactions.
  - **Exit criterion:** on a three-continent testnet the measured stale rate is below 2%. Until then the ADR
    stays proposed, and the alternative is 2.5-minute blocks (`T = 150`, subsidy `12.5 × 10^8`, halving
    840,000, weight 4,000,000).
- *Selfish mining.* Its advantage grows with the stale rate. The same exit criterion bounds it.
- *Timestamps.* The MTP window of 11 blocks now spans about 11 minutes, not about 2 hours. ASERT has no
  window to game, and [BLK-8] still bounds timestamps by wall-clock time. A test with miners whose clocks
  are off shows the effect.
- *Every "blocks" figure:*
  - Relative and absolute timelocks are counted in blocks, so wallets that convert time to blocks must use
    60 s.
  - The 16-bit relative lock reaches 65,535 blocks, about 45.5 days, when counted in blocks. Longer
    relative locks (vaults, inheritance) use the time form, 512 s units, up to about 388 days ([TX-9] bit
    22); absolute locks have no such limit. Decided: the field stays 16 bits.
  - The UI, the docs and the RPC help are reviewed for any figure that assumed 10 minutes.

**What changes in the code.**
- `ltr-consensus/src/params.rs`: `spacing`, a per-network `subsidy_base` and `halving_interval`,
  `coinbase_maturity` and `max_block_weight`.
- Everything that reads `COINBASE_MATURITY` or the weight constant reads the parameter instead.
- SPEC §6 ([SUBSIDY-1], [BLK-4], [BLK-10]) and §6.1.
- The Python references (`consensus_ref.py`, `rules_check.py`) are updated from the SPEC.
- Regenerated vectors:
  - ASERT at `T = 60`;
  - subsidy at every era boundary;
  - maturity at `c + 999` (invalid) and `c + 1000` (valid);
  - weight at the limit and one weight unit over.
- Wallet: the confirmation meter, and the fee estimator's horizons (blocks, not minutes).
- The devnet success check: subsidy amounts.

**Measurement, emulated (2026-12-06).** `scripts/propagation.py` runs six nodes, two on each of three
emulated continents. Every pair is linked through a proxy that adds the one-way delay between their
continents (10 ms within one; EU–US 40 ms, US–Asia 75 ms, EU–Asia 110 ms) and limits each direction to
50 Mbit/s. The nodes' own pings confirmed round trips of 20, 82, 152 and 222 ms.

Each round fills a block to main's weight limit with 266 real ML-DSA payments: 1,549,006 WU, about
1.44 MB (`benches/examples/propagation_load.rs`). A different node mines each round, and the script
times how long the block takes to connect on every other node. There were 30 rounds per scenario.

| Scenario | Delay to a node: median / p90 / max | Slowest node per round: median | Expected stale rate: 60 s / 150 s / 600 s blocks |
|---|---|---|---|
| Warm: every mempool already had the payments | 134 / 217 / 277 ms | 206 ms | **0.19 %** / 0.07 % / 0.02 % |
| Cold: mined at once, each mempool had only about a sixth of them | 316 / 632 / 694 ms | 609 ms | **0.48 %** / 0.19 % / 0.05 % |

How to read the table:
- The stale rate assumes equal hash rate on the six nodes. A node keeps mining on the old tip for `d_i`
  seconds, and finds a competing block in that time with probability `1 − e^(−d_i / (6T))`. This is
  summed over the receiving nodes and averaged over the rounds.
- The ADR's own, harsher formula, `1 − e^(−d/T)` with `d` the median slowest node per round, gives 0.34 %
  warm and 1.01 % cold at `T = 60` s.
- The warm case is the normal one. A payment usually waits about half a block interval to be mined, and
  in that time it reaches every mempool.
- The cold case is a deliberate worst case. The miner mined before transaction relay had run, so most
  receivers had to fetch most of the block's transactions with `getblocktxn`, a second round trip.
- In the warm case, relaying the 1.44 MB block cost a median of 120 KB sent by all six nodes together.
  In the cold case the byte count includes the round's transaction relay as well, so it is not
  comparable.

Both scenarios are under the 2 % exit criterion, the worst case by about half. **The ADR stays
proposed**, because the criterion names a real three-continent testnet: real links lose packets and
have jitter, and real machines differ. That run is `scripts/propagation.py`'s method on servers in three
regions. Accepting the ADR on the emulated result alone would need a decision of its own.

**Amendment 1 (2026-12-06): 800,000 WU, not 1,600,000.** Main's (and the devnet's) block weight is halved,
following review finding R-14.
- At 1,600,000 WU a minute, full blocks would grow the chain by about 2.1 GB a day, about 760 GB a year, far
  above what a home node keeps up with for decades.
- At 800,000 WU: about 137 single-input payments a block (about 2.3 a second), about 380 GB a year when every
  block is full. That is 48,000,000 WU an hour; each payment carries a 5.3 KB ML-DSA witness, so the limit is
  set by what a home node can carry per hour, not by a target number of payments.
- Raising a limit later is a hard fork; lowering it is a soft fork. So the chain starts at the lower limit,
  and a LIP can raise it when measured demand and node costs justify it.
- The stale-rate measurement above used full 1,549,006 WU blocks, so it is an upper bound for 800,000 WU
  blocks, which carry about half the bytes.
- The largest standard transaction stays 400,000 WU ([POL-2]), now half a block. Coin selection never
  needs more than about 70 inputs at that size.
