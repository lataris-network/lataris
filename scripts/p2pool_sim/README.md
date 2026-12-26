# Share-chain simulator (Stage 0 of `docs/design/p2pool.md`)

A model of the proposed share chain, written to test its parameters before any production code exists. Python 3
standard library only; every run is deterministic from its seed. The findings are in the design document,
section "Simulation results"; the tables it quotes are in `results/`.

| File | What it is |
|---|---|
| `sim.py` | The model: ASERT share targets, fork choice, uncles, propagation, the window, the split and the lottery, selfish and stubborn share miners, the sizes of outputs, inputs and the coinbase, populations |
| `experiments.py` | The experiments; each writes `results/<name>.md` (tables) and `results/<name>.json` (the numbers) |
| `sim_test.py` | Tests of the building blocks (about a second); run by `scripts/check.sh` and CI |

## Running

From the repository root. Long runs go through `scripts/heavy.sh`, which queues them behind other heavy jobs.

```sh
python3 -I scripts/p2pool_sim/sim_test.py                                   # the unit tests
scripts/heavy.sh python3 -I scripts/p2pool_sim/experiments.py all            # every experiment, ~50 min
scripts/heavy.sh python3 -I scripts/p2pool_sim/experiments.py selfish --runs 8 --seed 20261220
```

| Experiment | Question (design §16) | Model | Default runs | Time |
|---|---|---|---|---|
| `latency` | Uncle and orphan rates at 5, 10, 20, 30 s shares; is a slow miner or a phone paid fairly (item 2) | engine, 2 populations × 2 latencies × 4 intervals | 4 per row | ~3 min |
| `kwindow` | K = 16 / 32 / 64 / 128 / 256 and a window of 2,160 / 4,320: a small miner's variance, outputs per block, time to first payout, the block space payouts take (items 3, 8) | linear | 5 per population | ~2 min |
| `selfish` | The gain of selfish share mining at 10–70 % of the pool, with and without uncles, other depths and penalties; refusing others' uncles (item 4) | engine | 8 per row | ~12 min |
| `stubborn` | Stronger strategies: lead-, equal-fork- and trail-stubborn mining and their combinations, at 30–50 %, the strongest also at 10–25 % and with depth 6 or a 50 % penalty (item 4) | engine | 8 per row | ~15 min |
| `forkrule` | How the fork choice counts uncles' work (in full, a half, a fifth, none, each share once) against the strongest strategies at 20–40 %, and what each rule costs slow honest miners | engine | 6 per row | ~20 min |
| `grinding` | The gain of choosing the finder's lock and its uncles against the lottery, drawn over the share's own window (the first version) or the parent's (item 4) | linear | 4 per row | ~2 min |
| `parentgrind` | The lever left with the parent's window: choosing the parent (tip, an older ancestor, a tip of equal work); pot ordered by lock encoding or by seed; a constructed layout aligned with the points' spacing | linear | 4 per row | ~3 min |
| `withholding` | Discarding shares that are main blocks: in a closed pool and by infiltration | steady state + Monte Carlo | 8 | seconds |
| `asert` | The share target after the pool's hash rate ×10, ×0.1, ×2, ×0.5; arrival rates against the verification budgets | engine | 3 per scenario | ~1 min |
| `forkstart` | Which of two chains without a common share in store a node follows (design §5.5): the rate a private chain needs after pauses of 6 to 48 hours, by where the comparison starts; two parts of a pool that meet again; circles among three chains | work by main height | 6 per pause | ~1 min |
| `pause` | What a gap in the shares does to the targets and to the pay (design §5.3), by how much of it the schedule counts; a pool that comes back smaller, one that was too weak for the floor, a party that comes and goes or is back alone before the others, header times that make or hide a gap | one line of shares | 6 per case | ~2 min |
| `ceiling` | Where main's target is easier than the one the schedule asks for (design §5.3): a pool whose rate grows 10, 30 or 100 times, a party that mines on main parents with a time ahead, and the main cases of `pause` for a pool that is all of its network; with none, one and both of the limits at that end | one line of shares beside a main chain that follows its rate | 4 per case | ~1 min |

The base seed is 20261220 unless `--seed` is given; each run's seed is derived from it and the run's
coordinates, so a single row can be reproduced alone.

## The two models

**Engine** (`sim.Engine`). Every miner is a node with its own view of the share chain. A node mines on its best
tip (most cumulative work, uncles' work included; ties to the first seen) at its hash rate, as a Poisson process
whose rate is redrawn whenever its tip changes. A new share takes its target from ASERT ([DIFF-1]'s code, 10 s,
half-life 1,800 s, floor 2^16 hashes) and names up to 4 eligible uncles it knows, oldest first. Shares reach
each other node after `(access_i + access_j) × scale + core + hops × relay`, times a lognormal jitter, plus the
receiver's verification time; a share whose parent or uncles are still missing waits for them. Rewards are the
exact expectation over main-block luck: any share, on any branch, is a main block with a probability
proportional to its work, and a block pays its own window; a miner's expected reward is therefore the
work-weighted mean of its fraction of every share's window.

**Linear chain** (in `experiments.py`). No latency and no forks: shares 10 s apart on average, finders drawn by
hash rate, each share a main block with a fixed probability, and the split of design §6.2–6.4 computed exactly
(integer units, the lottery's points from a 256-bit seed per share). Used where forks do not matter: K, the
window, the lottery and its grinding, block withholding.

## Interpretations

Where the design leaves a choice open, the model takes the one below. Each is listed in the design's
"Simulation results" as a point for Stage 1 to fix in writing.

1. **Uncle depth.** "Shares whose parent is an ancestor of the new share at most 3 generations back" read
   literally allows uncles at most 2 heights below the new share (a parent at generation 1 makes the uncle a
   sibling of the new share itself, which an honest miner cannot have). The model reads depth 3 as Monero's
   P2Pool does: an uncle's height is at least the new share's height minus 3, and its parent is an ancestor.
2. **Penalty rounding.** The uncle's miner gets `w − floor(w / 5)`; the naming share's miner gets `floor(w / 5)`.
3. **Where an uncle counts.** An uncle's weight counts in a window at the position of the share that names it.
4. **The lottery's seed** is SHA-256 of the run's seed and the parent's height (it stands for the tagged hash
   of the parent share's id); locks are random 64-bit numbers. The pot is ordered by a hash of the seed and the
   lock (`sim.pot_key`, standing for the design's `LTR/p2plotorder` hash); the first version's order by lock
   encoding is kept for the comparisons in `grinding` and `parentgrind`.
5. **Header time** is the simulated time, whole seconds, raised to the median of the last 11 shares plus one.
   Clocks are exact; the 60-second future limit never applies.
6. **A selfish miner's main blocks.** A selfish share miner publishes a share that is a main block on the
   Lataris network at once (the block pays its private window) but keeps the share itself private. The design
   requires the full block for a share to get weight; it does not require the share for a block to count.
7. **Which window a block pays.** A block pays its parent's window and its own work to its finder, as the
   design now says (`sim.split_design`; `Params.pay = "parent"` in the engine). `sim.split` (the share's own
   window, the first version) is kept for the `grinding` experiment's comparison and `Params(pay="own")`.
8. **Fork choice** counts named uncles' work as `Params.fork_uncle_den` says (1: in full; 5: a fifth);
   `fork_uncles=False` counts main-line work only, and `fork_once=True` counts an uncle that is the other
   branch's own share for that branch only when two branches are compared (variants measured in `selfish` and
   `forkrule`). Every comparison of two branches, by honest and attacking nodes alike, goes through
   `Engine.diff`.

## What the model leaves out

These numbers come from a model. They are not measurements of a network, and Stage 3 (the testnet share chain)
is where the real values are measured.

- **Propagation** is a formula with assumed delays, not TCP, bandwidth, relay topology or peer counts. The
  orphan rates scale with the assumed delays; the ×3 rows show how much.
- **Phones.** The verification time of a share on a phone (100 ms here) and their being offline part of the
  time are assumptions; battery and data use are not modelled.
- **Main chain.** Main blocks are found at a fixed difficulty; stale main parents, main reorganisations that
  orphan a pool block, fees and transaction choice are left out.
- **Attacks** are the strategies coded here (Eyal and Sirer's selfish mining, the stubborn variants of Nayak
  et al., greedy grinders of the finder's lock, its uncles and its parent, steady-state block withholding); a
  cleverer strategy may do better. Eclipse attacks, floods of invalid shares and the
  budgets under them are not simulated; only honest arrival rates are compared with the budgets.
- **Scale.** Populations have 13 to 41 nodes and runs last one to eight simulated days; phones are given more
  hash rate in total than real phones have, so that their shares are numerous enough to measure.
