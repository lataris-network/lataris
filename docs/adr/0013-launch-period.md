# ADR 0013: A launch period, so nobody mines cheap coins at the start
Status: accepted (2026-12-06). Follows review finding R-01: a free period and a fast difficulty ramp.

**Problem.** Main starts at its easiest difficulty: genesis bits equal `pow_limit` (`0x1e00ffff`), about
2^24 hashes a block. ASERT with a two-day half-life raises the difficulty by one doubling for every 2,880 blocks
mined ahead of schedule. A single current SHA-256 machine (about 200 TH/s) is about 2^29 times that
difficulty's hash rate. It would therefore mine about 85,000 blocks before the difficulty caught up, most of
them within hours, collecting about 2 % of all coins. A larger operation collects more. That contradicts the
fair launch of `docs/LAUNCH.md` and cannot be undone after launch.

**Decision.** Three main-only parameters (§6.1):

| Parameter | Main | Devnet, regtest |
|---|---|---|
| `launch_free_blocks`: blocks 1 to this height pay no subsidy ([SUBSIDY-1]) | 4,320 (about 3 days) | 0 |
| `launch_half_life`: the ASERT half-life before `launch_until` ([DIFF-1]) | 3,600 s (one hour) | — |
| `launch_until`: ASERT re-anchors at this block, then uses the normal half-life | 43,200 (about 30 days) | 0 |

- During the free period there is nothing to win by racing the difficulty: early blocks pay only fees.
- During the first 30 days a hash-rate jump is absorbed 48 times faster than later, so a large miner who
  joins on day 3, 10 or 20 gains little more than its fair share.
- At block 43,200 ASERT re-anchors on that block's own difficulty. The switch to the two-day half-life is
  continuous: a child of block 43,200 takes its bits.
- The supply is at most 2,097,839,472,700,000 units, 20,978,394.727 LTR: 21,600 LTR less, because the free
  blocks issue nothing. (Corrected 2026-12-06: the first figure, 2,097,839,972,700,000, also counted height 0,
  but the genesis block issues nothing.) The halving heights do not move.

**Why 30 days and not only the free period.** The first proposal was the fast half-life for the free
period only. `scripts/launch_sim.py` showed that this does not cover a miner who waits out the free period.
Nobody has a reason to mine free blocks, so the difficulty at block 4,320 may reflect only a few
enthusiasts, and a large miner arriving then meets the two-day half-life:

| Rule (simulated; 10 TH/s of others from genesis) | 200 TH/s from genesis | 1 EH/s from genesis | 1 EH/s joins on day 3 | 1 EH/s joins on day 10 |
|---|---|---|---|---|
| Before this ADR | 1.36 % | 1.43 % | (1–3 % on arrival) | (1–3 % on arrival) |
| Free 4,320 blocks, one-hour half-life until block 4,320 | 0.011 % | 0.012 % | 1.12 % | 1.02 % |
| **Free 4,320 blocks, one-hour half-life until block 43,200** | 0.033 % | 0.035 % | 0.057 % | 0.048 % |

The figure is the miner's *excess*: the coins it mined above what the same blocks would have paid at the
difficulty of the whole network's real hash rate, as a share of all coins. It counts noise in its favour
(fast blocks raise it, slow ones do not lower it), so it overstates the gain slightly. A three-hour launch
half-life doubled the excess (0.07–0.09 %).

**Stability.** A one-hour half-life is 60 blocks. In steady hash rate the simulation keeps exactly 60.0
blocks an hour on average (two seeds, days 5–30). Single block intervals vary more than they will with
the two-day half-life, which is acceptable for a launch month.

**What remains.**
- After day 30 the two-day half-life applies. A miner with many times the network's hash rate who arrives
  later still gains about `log2(r) × 2,880` blocks' worth of cheap coins (0.07 % of all coins for each
  doubling, in the first era). That is ASERT's general behaviour on any small chain, and part of review finding
  R-02 (borrowable hash rate, ADR 0014), not a launch effect.
- The simulation is a model: hash rate in steps, no pools, no hash-rate rental market. The public testnet
  tests the rule with real hash-rate shocks (`docs/LAUNCH.md`, "Before mainnet").

**Alternatives.** A launch at an estimated real difficulty: if the guess is too high, the chain stalls,
because ASERT only moves when a block is found. A linear subsidy ramp (a slow start, the subsidy rising block by block): the same
incentive problem at the end of the ramp, and a less simple rule.

**Tests.** Rust: `the_launch_period_pays_nothing_then_the_schedule`, `the_launch_half_life_ends_with_a_new_anchor`,
`the_launch_half_life_then_a_new_anchor`, the supply total. Python: `consensus_ref.py` implements the rule from
the SPEC, and its vectors (`testdata/consensus/consensus.json`) cover subsidy heights 4,320 and 4,321 and ASERT
cases before and after block 43,200. The simulation: `python3 -I scripts/launch_sim.py`.
