## Stubborn share mining

Engine, 8 runs per row of two simulated days after a 12-hour start, base seed 20261220, the network, the pairing and the measures of `selfish`. Strategies (Nayak, Kumar, Miller and Shi, "Stubborn Mining", 2016), measured in cumulative work: lead-stubborn = when ahead and the public chain gains, publish only enough to tie, never to win outright; equal-fork-stubborn = a share found during a tie is kept private instead of published; trail-stubborn (n) = keep mining the own branch while at most n shares behind instead of giving up. Each block found is published on the main chain at once, its share kept private as the strategy says. A block pays its parent's window and its own work to its finder (design §6.2).

| strategy | attacker's hash share | ratio, honest | ratio, attacking | gain (attacking − honest) | honest shares orphaned | honest shares lost |
|---|---|---|---|---|---|---|
| selfish (Eyal-Sirer), names every uncle | 30% | 1.004 ± 0.004 | 1.003 ± 0.005 | -0.000 ± 0.004 | 20.8 % | 3.5 % |
| selfish (Eyal-Sirer), names every uncle | 40% | 1.003 ± 0.003 | 1.061 ± 0.005 | 0.058 ± 0.005 | 33.9 % | 9.5 % |
| selfish (Eyal-Sirer), names every uncle | 50% | 1.005 ± 0.004 | 1.156 ± 0.005 | 0.150 ± 0.006 | 52.2 % | 24.1 % |
| lead-stubborn, names every uncle | 30% | 1.003 ± 0.003 | 0.951 ± 0.005 | -0.051 ± 0.005 | 19.9 % | 6.2 % |
| lead-stubborn, names every uncle | 40% | 1.005 ± 0.003 | 1.049 ± 0.005 | 0.044 ± 0.006 | 34.6 % | 15.0 % |
| lead-stubborn, names every uncle | 50% | 1.002 ± 0.002 | 1.181 ± 0.007 | 0.179 ± 0.006 | 54.9 % | 32.4 % |
| equal-fork-stubborn, names every uncle | 30% | 1.004 ± 0.003 | 1.032 ± 0.004 | 0.028 ± 0.004 | 24.7 % | 8.0 % |
| equal-fork-stubborn, names every uncle | 40% | 1.002 ± 0.004 | 1.103 ± 0.005 | 0.102 ± 0.006 | 39.2 % | 16.2 % |
| equal-fork-stubborn, names every uncle | 50% | 1.004 ± 0.003 | 1.205 ± 0.004 | 0.201 ± 0.005 | 58.4 % | 32.3 % |
| trail-stubborn (1), names every uncle | 30% | 1.005 ± 0.005 | 1.009 ± 0.006 | 0.005 ± 0.007 | 21.6 % | 3.7 % |
| trail-stubborn (1), names every uncle | 40% | 1.004 ± 0.002 | 1.071 ± 0.005 | 0.067 ± 0.005 | 34.2 % | 9.8 % |
| trail-stubborn (1), names every uncle | 50% | 1.002 ± 0.001 | 1.165 ± 0.003 | 0.163 ± 0.003 | 52.8 % | 24.5 % |
| lead + equal-fork-stubborn, names every uncle | 30% | 1.001 ± 0.003 | 0.976 ± 0.003 | -0.025 ± 0.006 | 24.7 % | 10.9 % |
| lead + equal-fork-stubborn, names every uncle | 40% | 1.005 ± 0.003 | 1.091 ± 0.007 | 0.085 ± 0.006 | 41.4 % | 21.7 % |
| lead + equal-fork-stubborn, names every uncle | 50% | 1.003 ± 0.002 | 1.236 ± 0.008 | 0.234 ± 0.008 | 61.8 % | 40.2 % |
| lead + equal-fork + trail-stubborn (1), names every uncle | 30% | 1.001 ± 0.004 | 1.027 ± 0.008 | 0.026 ± 0.011 | 26.7 % | 12.0 % |
| lead + equal-fork + trail-stubborn (1), names every uncle | 40% | 1.005 ± 0.005 | 1.142 ± 0.005 | 0.137 ± 0.007 | 43.5 % | 23.0 % |
| lead + equal-fork + trail-stubborn (1), names every uncle | 50% | 1.003 ± 0.003 | 1.280 ± 0.006 | 0.277 ± 0.005 | 65.0 % | 42.0 % |
| lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.002 ± 0.003 | 1.094 ± 0.007 | 0.092 ± 0.009 | 31.6 % | 15.0 % |
| lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.006 ± 0.003 | 1.213 ± 0.005 | 0.207 ± 0.006 | 49.9 % | 27.0 % |
| lead + equal-fork + trail-stubborn (2), names every uncle | 50% | 1.004 ± 0.003 | 1.328 ± 0.004 | 0.323 ± 0.005 | 70.5 % | 45.4 % |
| lead + equal-fork-stubborn, names its own uncles | 30% | 1.004 ± 0.005 | 0.832 ± 0.010 | -0.172 ± 0.011 | 15.4 % | 5.8 % |
| lead + equal-fork-stubborn, names its own uncles | 40% | 1.005 ± 0.004 | 0.945 ± 0.004 | -0.060 ± 0.003 | 27.4 % | 14.7 % |
| lead + equal-fork-stubborn, names its own uncles | 50% | 1.002 ± 0.003 | 1.105 ± 0.007 | 0.103 ± 0.008 | 45.6 % | 32.3 % |
| lead + equal-fork + trail-stubborn (3), names every uncle | 20% | 1.001 ± 0.002 | 0.901 ± 0.010 | -0.100 ± 0.010 | 16.0 % | 6.3 % |
| lead + equal-fork + trail-stubborn (3), names every uncle | 25% | 1.006 ± 0.004 | 0.966 ± 0.006 | -0.040 ± 0.005 | 22.6 % | 10.1 % |
| lead + equal-fork + trail-stubborn (3), names every uncle | 30% | 1.003 ± 0.003 | 1.044 ± 0.005 | 0.041 ± 0.007 | 29.9 % | 14.7 % |
| lead + equal-fork + trail-stubborn (3), names every uncle | 40% | 1.004 ± 0.003 | 1.198 ± 0.004 | 0.194 ± 0.005 | 49.5 % | 27.6 % |
| lead + equal-fork + trail-stubborn (2), names every uncle, smaller shares | 10% | 0.998 ± 0.006 | 0.875 ± 0.013 | -0.123 ± 0.014 | 7.6 % | 1.8 % |
| lead + equal-fork + trail-stubborn (2), names every uncle, smaller shares | 20% | 1.003 ± 0.005 | 0.972 ± 0.007 | -0.031 ± 0.010 | 16.5 % | 6.5 % |
| lead + equal-fork + trail-stubborn (2), names every uncle, smaller shares | 25% | 1.005 ± 0.004 | 1.026 ± 0.005 | 0.020 ± 0.003 | 23.7 % | 10.2 % |
| equal-fork-stubborn, names every uncle, smaller shares | 20% | 1.001 ± 0.004 | 0.964 ± 0.005 | -0.037 ± 0.004 | 14.6 % | 3.4 % |
| equal-fork-stubborn, names every uncle, smaller shares | 25% | 1.003 ± 0.004 | 1.001 ± 0.004 | -0.003 ± 0.004 | 19.0 % | 5.4 % |
| lead + equal-fork + trail-stubborn (1), names every uncle, smaller shares | 20% | 1.001 ± 0.006 | 0.926 ± 0.009 | -0.075 ± 0.007 | 14.2 % | 4.8 % |
| lead + equal-fork + trail-stubborn (1), names every uncle, smaller shares | 25% | 1.004 ± 0.005 | 0.972 ± 0.006 | -0.032 ± 0.007 | 19.5 % | 7.9 % |
| depth 6; lead + equal-fork + trail-stubborn (2), names every uncle | 25% | 1.006 ± 0.006 | 1.031 ± 0.008 | 0.025 ± 0.008 | 23.8 % | 10.0 % |
| depth 6; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.007 ± 0.003 | 1.088 ± 0.007 | 0.081 ± 0.008 | 31.6 % | 14.2 % |
| depth 6; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.003 ± 0.003 | 1.199 ± 0.007 | 0.196 ± 0.006 | 50.3 % | 24.2 % |
| penalty 50 %; lead + equal-fork + trail-stubborn (2), names every uncle | 25% | 1.010 ± 0.004 | 1.027 ± 0.006 | 0.018 ± 0.008 | 23.5 % | 10.1 % |
| penalty 50 %; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.012 ± 0.004 | 1.115 ± 0.008 | 0.102 ± 0.007 | 31.2 % | 14.7 % |
| penalty 50 %; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.008 ± 0.003 | 1.271 ± 0.005 | 0.263 ± 0.007 | 49.5 % | 26.8 % |

(963 s)
