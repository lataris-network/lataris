## ASERT under hash-rate jumps, and the budgets

Engine, `nobig` tail at 20 kH/s, 3 runs per scenario, base seed 20261220. One well-connected miner joins after one day and leaves after two. Settled = minutes from the jump until the share target stays, for 30 minutes, within 0.8–1.25 of the target that gives 10 s at the new hash rate. Peak = main-chain shares per second in the first 5 minutes; worst interval = the largest expected interval (share work / hash rate) on the main chain in the first hour; orphaned = shares created in the first hour that are not on the final chain.

| scenario | event | settled after | not settled in 12 h | peak shares/s | worst interval | orphaned, first hour |
|---|---|---|---|---|---|---|
| big miner joins (×10), leaves (×0.1) | join | 67 ± 15 min | 0/3 | 0.69 ± 0.02 | 8 ± 1 s | 1.7 % |
| big miner joins (×10), leaves (×0.1) | leave | 156 ± 18 min | 0/3 | 0.01 ± 0.00 | 99 ± 21 s | 0.4 % |
| doubling (×2), halving (×0.5) | join | 46 ± 16 min | 0/3 | 0.20 ± 0.08 | 9 ± 0 s | 4.2 % |
| doubling (×2), halving (×0.5) | leave | 58 ± 11 min | 0/3 | 0.07 ± 0.00 | 19 ± 2 s | 3.7 % |

- big miner joins (×10), leaves (×0.1): at one phone, at most 5 share(s) in any second, 18 in 10 s, 67 in a minute (verification at 100 ms a share: 11 % of one core in the worst minute); shares with more than 4 eligible uncles: 0.
- doubling (×2), halving (×0.5): at one phone, at most 5 share(s) in any second, 9 in 10 s, 21 in a minute (verification at 100 ms a share: 4 % of one core in the worst minute); shares with more than 4 eligible uncles: 0.

Budgets of design §7.2 for comparison: tip lane 2/s (burst 20), per group inbound 1/s (burst 20), per group outbound 20/s (burst 4,400), all inbound 1/s on a phone and 4/s on a desktop.

(26 s)
