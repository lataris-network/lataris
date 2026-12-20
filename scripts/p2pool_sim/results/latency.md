## Latency: orphans, uncles and fairness by share interval

Engine, one simulated day after a one-hour start, 4 runs per row, base seed 20261220. Populations: `today` = one miner with 85 % of the pool, 16 desktops (8 %), 4 slow links (2 %), 19 phones (5 %); `nobig` = the same tail alone (65 / 15 / 20 %). Phones are given more hash rate in total than real phones have so that their shares are numerous enough to measure; a share's fate does not depend on its own miner's hash rate while that is small. Latency ×1: access delays (one way, medians) 10 ms big, 40 ms desktop, 500 ms slow, 200 ms phone; core 50 ms + 2 relay hops of 15 ms; verification 1.6 ms big, 15 ms desktop, 100 ms phone; lognormal jitter. ×3 multiplies the access delays by three.

Orphaned = not on the final best chain (named as an uncle or lost). Lost = orphaned and never named. Overflow = shares that had more eligible uncles than 4. Efficiency = a class's share of credited work (main-line work, 80 % of its uncled work, the 20 % bonuses for naming) divided by its share of the work it found: 1 is fair; it removes the luck of finding shares, so it measures what latency costs. ± is a 95 % interval over runs.

| population | latency | interval | orphaned | lost | overflow | orphaned by class | efficiency by class |
|---|---|---|---|---|---|---|---|
| today | ×1 | 5 s | 1.45 % | 0.006 % | 0.000 % | big 0.1 % · desktop 4.9 % · phone 11.9 % · slow 20.2 % | big 1.003 ± 0.001 · desktop 0.993 ± 0.002 · phone 0.978 ± 0.008 · slow 0.962 ± 0.014 |
| today | ×1 | 10 s | 0.93 % | 0.003 % | 0.000 % | big 0.0 % · desktop 3.4 % · phone 7.6 % · slow 12.0 % | big 1.002 ± 0.000 · desktop 0.995 ± 0.002 · phone 0.986 ± 0.003 · slow 0.977 ± 0.007 |
| today | ×1 | 20 s | 0.48 % | 0.000 % | 0.000 % | big 0.0 % · desktop 1.3 % · phone 4.0 % · slow 8.0 % | big 1.001 ± 0.000 · desktop 0.998 ± 0.004 · phone 0.992 ± 0.001 · slow 0.985 ± 0.008 |
| today | ×1 | 30 s | 0.32 % | 0.000 % | 0.000 % | big 0.0 % · desktop 0.7 % · phone 3.2 % · slow 4.6 % | big 1.001 ± 0.000 · desktop 0.999 ± 0.003 · phone 0.995 ± 0.004 · slow 0.992 ± 0.012 |
| today | ×3 | 5 s | 3.24 % | 0.087 % | 0.000 % | big 0.1 % · desktop 8.7 % · phone 27.1 % · slow 55.2 % | big 1.007 ± 0.001 · desktop 0.989 ± 0.004 · phone 0.949 ± 0.010 · slow 0.870 ± 0.016 |
| today | ×3 | 10 s | 1.97 % | 0.023 % | 0.000 % | big 0.1 % · desktop 5.0 % · phone 16.7 % · slow 32.4 % | big 1.004 ± 0.001 · desktop 0.994 ± 0.002 · phone 0.969 ± 0.008 · slow 0.932 ± 0.045 |
| today | ×3 | 20 s | 0.97 % | 0.000 % | 0.000 % | big 0.0 % · desktop 1.6 % · phone 9.7 % · slow 18.4 % | big 1.002 ± 0.000 · desktop 0.998 ± 0.003 · phone 0.984 ± 0.006 · slow 0.966 ± 0.005 |
| today | ×3 | 30 s | 0.70 % | 0.000 % | 0.000 % | big 0.0 % · desktop 1.1 % · phone 5.9 % · slow 12.7 % | big 1.001 ± 0.000 · desktop 1.000 ± 0.003 · phone 0.990 ± 0.005 · slow 0.977 ± 0.002 |
| nobig | ×1 | 5 s | 8.07 % | 0.189 % | 0.000 % | desktop 4.0 % · phone 12.8 % · slow 19.4 % | desktop 1.010 ± 0.004 · phone 0.990 ± 0.003 · slow 0.972 ± 0.019 |
| nobig | ×1 | 10 s | 4.32 % | 0.061 % | 0.000 % | desktop 1.9 % · phone 6.5 % · slow 12.1 % | desktop 1.006 ± 0.001 · phone 0.995 ± 0.002 · slow 0.982 ± 0.009 |
| nobig | ×1 | 20 s | 2.28 % | 0.006 % | 0.000 % | desktop 1.1 % · phone 3.3 % · slow 6.1 % | desktop 1.002 ± 0.001 · phone 0.998 ± 0.001 · slow 0.993 ± 0.003 |
| nobig | ×1 | 30 s | 1.29 % | 0.000 % | 0.000 % | desktop 0.6 % · phone 2.7 % · slow 2.6 % | desktop 1.002 ± 0.001 · phone 0.997 ± 0.002 · slow 0.997 ± 0.002 |
| nobig | ×3 | 5 s | 18.61 % | 1.336 % | 0.000 % | desktop 8.0 % · phone 26.6 % · slow 54.3 % | desktop 1.034 ± 0.009 · phone 0.979 ± 0.013 · slow 0.879 ± 0.044 |
| nobig | ×3 | 10 s | 10.17 % | 0.357 % | 0.000 % | desktop 4.3 % · phone 14.5 % · slow 29.9 % | desktop 1.015 ± 0.004 · phone 0.991 ± 0.001 · slow 0.948 ± 0.014 |
| nobig | ×3 | 20 s | 5.11 % | 0.071 % | 0.000 % | desktop 2.0 % · phone 7.9 % · slow 14.8 % | desktop 1.007 ± 0.002 · phone 0.994 ± 0.004 · slow 0.979 ± 0.009 |
| nobig | ×3 | 30 s | 3.27 % | 0.050 % | 0.000 % | desktop 1.4 % · phone 4.9 % · slow 9.3 % | desktop 1.004 ± 0.001 · phone 0.996 ± 0.002 · slow 0.988 ± 0.004 |

(90 s)
