## The fork choice's count of uncles' work against stubborn share mining

Engine, 6 runs per row of two simulated days after a 12-hour start, base seed 20261220, the network, pairing and measures of `selfish`; the strategies of `stubborn`, the attacker naming every uncle it can. Rules: a share's cumulative work adds its uncles' work in full (design §5.5 before the second pass), a half, a fifth or none of it; or in full but, when two branches are compared, an uncle that is the other branch's own share counts for that branch only.

| rule; strategy | attacker's hash share | ratio, honest | ratio, attacking | gain (attacking − honest) | honest shares orphaned | honest shares lost |
|---|---|---|---|---|---|---|
| uncles' work in full; selfish (Eyal-Sirer), names every uncle | 20% | 1.006 ± 0.008 | 0.956 ± 0.009 | -0.050 ± 0.016 | 12.3 % | 1.1 % |
| uncles' work in full; selfish (Eyal-Sirer), names every uncle | 30% | 1.005 ± 0.006 | 1.004 ± 0.007 | -0.001 ± 0.007 | 20.9 % | 3.4 % |
| uncles' work in full; selfish (Eyal-Sirer), names every uncle | 40% | 1.003 ± 0.003 | 1.059 ± 0.003 | 0.056 ± 0.006 | 33.6 % | 9.4 % |
| uncles' work in full; equal-fork-stubborn, names every uncle | 20% | 1.006 ± 0.003 | 0.966 ± 0.012 | -0.040 ± 0.014 | 14.0 % | 3.3 % |
| uncles' work in full; equal-fork-stubborn, names every uncle | 30% | 0.999 ± 0.005 | 1.031 ± 0.006 | 0.031 ± 0.009 | 24.6 % | 7.8 % |
| uncles' work in full; equal-fork-stubborn, names every uncle | 40% | 1.005 ± 0.004 | 1.104 ± 0.006 | 0.099 ± 0.007 | 39.6 % | 16.3 % |
| uncles' work in full; lead + equal-fork + trail-stubborn (2), names every uncle | 20% | 1.009 ± 0.008 | 0.972 ± 0.005 | -0.037 ± 0.011 | 16.8 % | 6.5 % |
| uncles' work in full; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.001 ± 0.006 | 1.090 ± 0.008 | 0.089 ± 0.011 | 31.2 % | 14.5 % |
| uncles' work in full; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.005 ± 0.003 | 1.212 ± 0.006 | 0.207 ± 0.007 | 49.5 % | 26.8 % |
| uncles' work halved; selfish (Eyal-Sirer), names every uncle | 20% | 1.005 ± 0.005 | 0.964 ± 0.010 | -0.041 ± 0.014 | 12.4 % | 1.5 % |
| uncles' work halved; selfish (Eyal-Sirer), names every uncle | 30% | 1.002 ± 0.004 | 1.027 ± 0.004 | 0.025 ± 0.005 | 22.0 % | 5.7 % |
| uncles' work halved; selfish (Eyal-Sirer), names every uncle | 40% | 1.007 ± 0.002 | 1.147 ± 0.005 | 0.141 ± 0.003 | 42.4 % | 21.5 % |
| uncles' work halved; equal-fork-stubborn, names every uncle | 20% | 1.008 ± 0.011 | 0.968 ± 0.004 | -0.040 ± 0.012 | 14.9 % | 3.9 % |
| uncles' work halved; equal-fork-stubborn, names every uncle | 30% | 1.004 ± 0.006 | 1.054 ± 0.005 | 0.050 ± 0.007 | 26.7 % | 10.5 % |
| uncles' work halved; equal-fork-stubborn, names every uncle | 40% | 1.006 ± 0.006 | 1.212 ± 0.008 | 0.206 ± 0.009 | 48.0 % | 28.9 % |
| uncles' work halved; lead + equal-fork + trail-stubborn (2), names every uncle | 20% | 1.008 ± 0.006 | 0.918 ± 0.006 | -0.090 ± 0.009 | 16.3 % | 6.6 % |
| uncles' work halved; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.002 ± 0.004 | 1.030 ± 0.005 | 0.028 ± 0.007 | 30.5 % | 15.8 % |
| uncles' work halved; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.004 ± 0.003 | 1.217 ± 0.017 | 0.212 ± 0.016 | 52.1 % | 35.7 % |
| a fifth of uncles' work; selfish (Eyal-Sirer), names every uncle | 20% | 1.003 ± 0.006 | 0.965 ± 0.003 | -0.038 ± 0.007 | 12.5 % | 1.6 % |
| a fifth of uncles' work; selfish (Eyal-Sirer), names every uncle | 30% | 1.002 ± 0.003 | 1.031 ± 0.005 | 0.029 ± 0.006 | 23.0 % | 6.5 % |
| a fifth of uncles' work; selfish (Eyal-Sirer), names every uncle | 40% | 1.003 ± 0.003 | 1.171 ± 0.016 | 0.168 ± 0.017 | 43.6 % | 23.5 % |
| a fifth of uncles' work; equal-fork-stubborn, names every uncle | 20% | 1.005 ± 0.008 | 0.977 ± 0.005 | -0.029 ± 0.010 | 14.6 % | 3.9 % |
| a fifth of uncles' work; equal-fork-stubborn, names every uncle | 30% | 1.003 ± 0.005 | 1.062 ± 0.007 | 0.058 ± 0.008 | 27.2 % | 11.2 % |
| a fifth of uncles' work; equal-fork-stubborn, names every uncle | 40% | 1.002 ± 0.003 | 1.231 ± 0.015 | 0.229 ± 0.016 | 49.2 % | 30.7 % |
| a fifth of uncles' work; lead + equal-fork + trail-stubborn (2), names every uncle | 20% | 1.000 ± 0.006 | 0.888 ± 0.014 | -0.112 ± 0.012 | 15.9 % | 6.6 % |
| a fifth of uncles' work; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.002 ± 0.005 | 1.008 ± 0.011 | 0.007 ± 0.009 | 29.9 % | 16.2 % |
| a fifth of uncles' work; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.003 ± 0.004 | 1.218 ± 0.010 | 0.216 ± 0.013 | 52.4 % | 36.9 % |
| no uncles' work; selfish (Eyal-Sirer), names every uncle | 20% | 1.007 ± 0.006 | 0.960 ± 0.008 | -0.047 ± 0.004 | 12.5 % | 1.3 % |
| no uncles' work; selfish (Eyal-Sirer), names every uncle | 30% | 1.003 ± 0.003 | 1.031 ± 0.005 | 0.027 ± 0.005 | 23.2 % | 5.3 % |
| no uncles' work; selfish (Eyal-Sirer), names every uncle | 40% | 1.002 ± 0.004 | 1.160 ± 0.012 | 0.158 ± 0.016 | 44.5 % | 21.3 % |
| no uncles' work; equal-fork-stubborn, names every uncle | 20% | 1.005 ± 0.003 | 0.974 ± 0.005 | -0.031 ± 0.006 | 14.5 % | 3.7 % |
| no uncles' work; equal-fork-stubborn, names every uncle | 30% | 1.003 ± 0.007 | 1.059 ± 0.007 | 0.056 ± 0.007 | 27.4 % | 9.9 % |
| no uncles' work; equal-fork-stubborn, names every uncle | 40% | 1.004 ± 0.003 | 1.211 ± 0.008 | 0.207 ± 0.011 | 50.6 % | 28.1 % |
| no uncles' work; lead + equal-fork + trail-stubborn (2), names every uncle | 20% | 0.998 ± 0.004 | 0.971 ± 0.013 | -0.027 ± 0.015 | 19.1 % | 7.6 % |
| no uncles' work; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.004 ± 0.005 | 1.123 ± 0.014 | 0.118 ± 0.016 | 37.3 % | 18.1 % |
| no uncles' work; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.004 ± 0.004 | 1.350 ± 0.015 | 0.347 ± 0.017 | 63.0 % | 39.4 % |
| in full, each share counted once; selfish (Eyal-Sirer), names every uncle | 20% | 1.004 ± 0.003 | 0.959 ± 0.008 | -0.046 ± 0.007 | 11.9 % | 1.2 % |
| in full, each share counted once; selfish (Eyal-Sirer), names every uncle | 30% | 1.003 ± 0.006 | 1.012 ± 0.005 | 0.009 ± 0.008 | 21.8 % | 3.9 % |
| in full, each share counted once; selfish (Eyal-Sirer), names every uncle | 40% | 1.004 ± 0.005 | 1.085 ± 0.004 | 0.081 ± 0.007 | 36.5 % | 11.6 % |
| in full, each share counted once; equal-fork-stubborn, names every uncle | 20% | 1.004 ± 0.005 | 0.966 ± 0.004 | -0.038 ± 0.008 | 14.0 % | 3.4 % |
| in full, each share counted once; equal-fork-stubborn, names every uncle | 30% | 1.004 ± 0.003 | 1.039 ± 0.006 | 0.035 ± 0.004 | 25.4 % | 8.5 % |
| in full, each share counted once; equal-fork-stubborn, names every uncle | 40% | 1.002 ± 0.003 | 1.121 ± 0.007 | 0.119 ± 0.008 | 41.7 % | 18.0 % |
| in full, each share counted once; lead + equal-fork + trail-stubborn (2), names every uncle | 20% | 1.000 ± 0.007 | 0.977 ± 0.012 | -0.024 ± 0.013 | 19.1 % | 7.4 % |
| in full, each share counted once; lead + equal-fork + trail-stubborn (2), names every uncle | 30% | 1.003 ± 0.004 | 1.099 ± 0.011 | 0.096 ± 0.014 | 35.0 % | 16.0 % |
| in full, each share counted once; lead + equal-fork + trail-stubborn (2), names every uncle | 40% | 1.003 ± 0.005 | 1.237 ± 0.003 | 0.234 ± 0.006 | 54.5 % | 29.3 % |

What each rule costs honest miners: `nobig` population, latency ×3, 10-second shares, one day after a one-hour start, 6 runs (efficiency as in `latency`).

| rule | orphaned | phones' efficiency | slow links' efficiency |
|---|---|---|---|
| uncles' work in full | 9.87 % | 0.988 ± 0.004 | 0.951 ± 0.008 |
| uncles' work halved | 9.81 % | 0.986 ± 0.005 | 0.960 ± 0.012 |
| a fifth of uncles' work | 9.99 % | 0.992 ± 0.004 | 0.950 ± 0.009 |
| no uncles' work | 9.83 % | 0.989 ± 0.005 | 0.951 ± 0.020 |
| in full, each share counted once | 10.34 % | 0.992 ± 0.004 | 0.943 ± 0.011 |

(811 s)
