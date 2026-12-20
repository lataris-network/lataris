## Selfish share mining

Engine, 8 runs per row of two simulated days after a 12-hour start, base seed 20261220; each run is repeated with the same seed and network, once with the attacker mining honestly and once selfishly, and the gain is the paired difference. Network: the attacker (all its hash rate in one node, 10 ms access) and 12 honest nodes (8 desktops, 2 slow links, 2 phones). Strategy: Eyal and Sirer's, measured in cumulative work: withhold own shares, publish all when the honest chain comes within one share, publish up to the honest chain's work when further ahead, give up when behind. A block pays its parent's window and its own work to its finder (design §6.2). The attacker publishes any main block at once but keeps its share private (nothing in the design prevents this) and names only its own shares as uncles unless the row says otherwise. The last rows are not selfish mining: the miner publishes every share at once but never names another miner's share as an uncle.

Ratio = the attacker's expected reward share (work-weighted mean of its fraction of each share's window, all branches) divided by its share of the work found; 1 is fair. ± is a 95 % interval.

| rules | attacker's hash share | ratio, honest | ratio, attacking | gain (attacking − honest) | honest shares orphaned | honest shares lost |
|---|---|---|---|---|---|---|
| default (4 / 3 / 20 %) | 10% | 1.007 ± 0.009 | 0.882 ± 0.008 | -0.125 ± 0.006 | 6.1 % | 0.2 % |
| default (4 / 3 / 20 %) | 30% | 1.004 ± 0.004 | 0.955 ± 0.003 | -0.049 ± 0.006 | 18.6 % | 4.1 % |
| default (4 / 3 / 20 %) | 40% | 1.003 ± 0.003 | 1.012 ± 0.004 | 0.009 ± 0.004 | 29.6 % | 10.8 % |
| default (4 / 3 / 20 %) | 50% | 1.003 ± 0.002 | 1.114 ± 0.004 | 0.112 ± 0.004 | 45.9 % | 26.8 % |
| default (4 / 3 / 20 %) | 70% | 1.003 ± 0.002 | 1.426 ± 0.005 | 0.423 ± 0.006 | 100.0 % | 100.0 % |
| no uncles | 10% | 1.022 ± 0.006 | 0.490 ± 0.013 | -0.532 ± 0.013 | 6.3 % | 6.3 % |
| no uncles | 30% | 1.018 ± 0.004 | 0.991 ± 0.008 | -0.028 ± 0.007 | 22.8 % | 22.8 % |
| no uncles | 40% | 1.015 ± 0.003 | 1.276 ± 0.011 | 0.262 ± 0.012 | 43.9 % | 43.9 % |
| no uncles | 50% | 1.015 ± 0.002 | 1.900 ± 0.024 | 0.884 ± 0.024 | 94.8 % | 94.8 % |
| no uncles | 70% | 1.011 ± 0.002 | 1.430 ± 0.005 | 0.418 ± 0.006 | 100.0 % | 100.0 % |
| depth 6 | 30% | 1.004 ± 0.005 | 0.942 ± 0.003 | -0.062 ± 0.004 | 18.4 % | 2.2 % |
| depth 6 | 40% | 1.006 ± 0.003 | 0.975 ± 0.004 | -0.031 ± 0.003 | 28.8 % | 5.8 % |
| depth 6 | 50% | 1.005 ± 0.003 | 1.029 ± 0.002 | 0.025 ± 0.005 | 42.2 % | 13.9 % |
| penalty 50 % | 30% | 1.010 ± 0.004 | 0.869 ± 0.005 | -0.141 ± 0.006 | 18.7 % | 3.9 % |
| penalty 50 % | 50% | 1.008 ± 0.003 | 1.086 ± 0.005 | 0.077 ± 0.006 | 46.3 % | 27.1 % |
| attacker names every uncle | 30% | 1.004 ± 0.004 | 1.006 ± 0.007 | 0.002 ± 0.006 | 20.7 % | 3.4 % |
| attacker names every uncle | 40% | 1.005 ± 0.003 | 1.061 ± 0.005 | 0.056 ± 0.003 | 34.0 % | 9.5 % |
| attacker names every uncle | 50% | 1.004 ± 0.003 | 1.154 ± 0.007 | 0.150 ± 0.006 | 52.7 % | 24.7 % |
| depth 6, attacker names every uncle | 30% | 1.005 ± 0.004 | 1.000 ± 0.004 | -0.004 ± 0.006 | 20.9 % | 2.8 % |
| depth 6, attacker names every uncle | 40% | 1.005 ± 0.003 | 1.049 ± 0.005 | 0.044 ± 0.005 | 34.4 % | 7.0 % |
| depth 6, attacker names every uncle | 50% | 1.004 ± 0.003 | 1.118 ± 0.005 | 0.114 ± 0.002 | 53.1 % | 16.5 % |
| fork choice without uncles' work | 30% | 1.004 ± 0.003 | 1.015 ± 0.006 | 0.010 ± 0.008 | 23.5 % | 8.5 % |
| fork choice without uncles' work | 40% | 1.004 ± 0.003 | 1.171 ± 0.004 | 0.167 ± 0.006 | 44.7 % | 28.5 % |
| fork choice without uncles' work | 50% | 1.005 ± 0.003 | 1.874 ± 0.028 | 0.869 ± 0.029 | 96.0 % | 94.3 % |
| fork choice without uncles' work, attacker names every uncle | 30% | 1.003 ± 0.003 | 1.026 ± 0.004 | 0.024 ± 0.006 | 23.0 % | 5.4 % |
| fork choice without uncles' work, attacker names every uncle | 40% | 1.003 ± 0.004 | 1.163 ± 0.008 | 0.160 ± 0.006 | 44.2 % | 21.2 % |
| fork choice without uncles' work, attacker names every uncle | 50% | 1.004 ± 0.002 | 1.832 ± 0.032 | 0.828 ± 0.032 | 94.8 % | 91.1 % |
| honest, but names only its own uncles | 30% | 1.006 ± 0.002 | 1.002 ± 0.002 | -0.004 ± 0.001 | 3.2 % | 0.2 % |
| honest, but names only its own uncles | 50% | 1.002 ± 0.003 | 1.001 ± 0.002 | -0.001 ± 0.001 | 3.4 % | 0.5 % |
| honest, but names only its own uncles | 85% | 1.001 ± 0.001 | 1.004 ± 0.001 | 0.003 ± 0.000 | 4.0 % | 2.5 % |

(684 s)
