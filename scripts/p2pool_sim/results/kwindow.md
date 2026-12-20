## K and the window

Linear model (no forks), base seed 20261220. `small`: 6 desktops (1.8 kH/s), 10 laptops (0.6 kH/s), 100 phones (30 H/s), about 20 kH/s, finding 15 % of main's blocks; `alljoin`: the same plus one miner with 85 % of the pool, which is the whole network. Tracked newcomers (10 phones at 30 H/s, 5 laptops, 2 desktops) join after one day; their payouts are compared with their fair share of the same blocks. `flat400` / `flat128`: 400 or 128 equal miners, the pool finding every block (the worst case for outputs). Shares are 10 s apart on average, every share counts the same. A block pays its parent's window and its own share to its finder, with the pot in seed order (design §6.2–6.4).

Paid/fair = payouts against the miner's hash-rate share of the same blocks (share luck included; ± over miners and runs). Paid/PPLNS = payouts against the exact PPLNS amounts of its window weight (tests the lottery's expectation). Daily sd = standard deviation of a day's payout divided by the fair daily amount, days 2–7 after joining. First payout = hours from joining to the first block that pays it (spendable 1,000 blocks later).

### `small` (5 runs of 8 days, a share is a main block with probability 0.025)

| window | K | outputs/block | max | smallest output (LTR) | phone: paid/fair | phone: paid/PPLNS | phone: daily sd | phone: days with 0 | phone: first payout median / p90 | phone: outputs/day | laptop: paid/fair | laptop: paid/PPLNS | laptop: daily sd | laptop: days with 0 | laptop: first payout median / p90 | laptop: outputs/day |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 2160 | 16 | 16.1 | 17 | 0.00231 | 1.090 ± 0.074 | 1.047 ± 0.057 | 0.62 | 2 % | 7.6 / 15.2 h | 4.9 | 0.993 ± 0.019 | 0.992 ± 0.011 | 0.11 | 0 % | 1.7 / 2.6 h | 87.0 |
| 2160 | 32 | 23.2 | 25 | 0.00231 | 1.045 ± 0.055 | 1.006 ± 0.037 | 0.45 | 0 % | 6.1 / 14.2 h | 8.7 | 0.997 ± 0.015 | 0.996 ± 0.007 | 0.08 | 0 % | 0.9 / 1.7 h | 162.6 |
| 2160 | 64 | 31.1 | 34 | 0.00231 | 1.042 ± 0.044 | 1.004 ± 0.024 | 0.38 | 0 % | 4.6 / 9.1 h | 17.6 | 1.001 ± 0.013 | 1.000 ± 0.000 | 0.07 | 0 % | 0.7 / 1.4 h | 217.9 |
| 2160 | 128 | 39.2 | 44 | 0.00231 | 1.023 ± 0.041 | 0.985 ± 0.017 | 0.35 | 0 % | 2.8 / 9.1 h | 33.3 | 1.001 ± 0.013 | 1.000 ± 0.000 | 0.07 | 0 % | 0.4 / 1.1 h | 218.0 |
| 2160 | 256 | 55.3 | 63 | 0.00231 | 1.035 ± 0.035 | 0.999 ± 0.010 | 0.31 | 0 % | 2.5 / 7.2 h | 66.1 | 1.001 ± 0.013 | 1.000 ± 0.000 | 0.07 | 0 % | 0.4 / 0.9 h | 218.0 |
| 4320 | 16 | 16.1 | 17 | 0.00116 | 1.018 ± 0.066 | 0.978 ± 0.047 | 0.57 | 3 % | 10.9 / 18.4 h | 4.6 | 1.002 ± 0.022 | 1.000 ± 0.016 | 0.11 | 0 % | 1.4 / 4.8 h | 87.7 |
| 4320 | 32 | 23.2 | 25 | 0.00116 | 1.029 ± 0.054 | 0.990 ± 0.036 | 0.43 | 1 % | 8.4 / 14.2 h | 8.5 | 1.001 ± 0.014 | 1.000 ± 0.007 | 0.08 | 0 % | 1.3 / 3.5 h | 162.6 |
| 4320 | 64 | 31.1 | 33 | 0.00116 | 1.037 ± 0.043 | 1.001 ± 0.023 | 0.39 | 0 % | 5.0 / 11.5 h | 17.5 | 1.002 ± 0.013 | 1.000 ± 0.000 | 0.06 | 0 % | 0.9 / 2.2 h | 218.0 |
| 4320 | 128 | 39.3 | 43 | 0.00116 | 1.042 ± 0.034 | 1.009 ± 0.018 | 0.32 | 0 % | 4.3 / 8.8 h | 34.0 | 1.002 ± 0.013 | 1.000 ± 0.000 | 0.06 | 0 % | 0.5 / 1.2 h | 218.0 |
| 4320 | 256 | 55.5 | 62 | 0.00116 | 1.036 ± 0.038 | 0.999 ± 0.012 | 0.30 | 0 % | 4.2 / 8.2 h | 66.2 | 1.002 ± 0.013 | 1.000 ± 0.000 | 0.06 | 0 % | 0.7 / 1.0 h | 218.0 |

### `alljoin` (5 runs of 8 days, a share is a main block with probability 0.167)

| window | K | outputs/block | max | smallest output (LTR) | phone: paid/fair | phone: paid/PPLNS | phone: daily sd | phone: days with 0 | phone: first payout median / p90 | phone: outputs/day | laptop: paid/fair | laptop: paid/PPLNS | laptop: daily sd | laptop: days with 0 | laptop: first payout median / p90 | laptop: outputs/day |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 2160 | 16 | 4.8 | 6 | 0.00231 | 0.983 ± 0.084 | 0.989 ± 0.047 | 0.74 | 11 % | 9.6 / 28.5 h | 6.2 | 1.007 ± 0.028 | 1.005 ± 0.013 | 0.18 | 0 % | 1.3 / 2.4 h | 126.7 |
| 2160 | 32 | 7.7 | 10 | 0.00231 | 0.980 ± 0.079 | 0.988 ± 0.036 | 0.71 | 8 % | 7.8 / 26.8 h | 10.9 | 0.999 ± 0.033 | 0.997 ± 0.012 | 0.17 | 0 % | 0.8 / 2.2 h | 221.8 |
| 2160 | 64 | 13.6 | 16 | 0.00231 | 1.021 ± 0.083 | 1.025 ± 0.032 | 0.73 | 8 % | 7.5 / 26.6 h | 21.5 | 0.998 ± 0.027 | 0.997 ± 0.008 | 0.15 | 0 % | 0.9 / 2.3 h | 419.8 |
| 2160 | 128 | 20.5 | 25 | 0.00231 | 0.976 ± 0.077 | 0.980 ± 0.018 | 0.69 | 8 % | 7.9 / 26.7 h | 40.9 | 1.003 ± 0.028 | 1.002 ± 0.004 | 0.15 | 0 % | 0.7 / 1.8 h | 835.0 |
| 2160 | 256 | 28.7 | 33 | 0.00231 | 0.999 ± 0.078 | 1.000 ± 0.010 | 0.68 | 7 % | 7.5 / 26.6 h | 83.5 | 1.001 ± 0.027 | 1.000 ± 0.001 | 0.15 | 0 % | 0.6 / 2.0 h | 1329.4 |
| 4320 | 16 | 4.9 | 6 | 0.00116 | 0.968 ± 0.088 | 0.966 ± 0.044 | 0.76 | 11 % | 11.6 / 30.1 h | 6.2 | 1.000 ± 0.036 | 0.997 ± 0.018 | 0.17 | 0 % | 1.3 / 5.0 h | 127.8 |
| 4320 | 32 | 7.8 | 9 | 0.00116 | 0.985 ± 0.080 | 0.993 ± 0.033 | 0.70 | 7 % | 10.2 / 27.7 h | 11.1 | 1.001 ± 0.028 | 0.999 ± 0.012 | 0.16 | 0 % | 1.2 / 3.2 h | 224.3 |
| 4320 | 64 | 13.6 | 16 | 0.00116 | 0.973 ± 0.084 | 0.975 ± 0.025 | 0.69 | 6 % | 9.1 / 27.3 h | 20.5 | 0.997 ± 0.026 | 0.995 ± 0.007 | 0.15 | 0 % | 1.1 / 2.3 h | 418.7 |
| 4320 | 128 | 20.4 | 24 | 0.00116 | 1.004 ± 0.072 | 1.017 ± 0.019 | 0.67 | 5 % | 7.9 / 26.7 h | 41.9 | 1.004 ± 0.027 | 1.001 ± 0.003 | 0.15 | 0 % | 0.9 / 2.3 h | 835.9 |
| 4320 | 256 | 29.2 | 33 | 0.00116 | 0.997 ± 0.074 | 1.005 ± 0.012 | 0.67 | 5 % | 7.8 / 26.7 h | 83.8 | 1.002 ± 0.027 | 1.000 ± 0.001 | 0.14 | 0 % | 0.7 / 1.8 h | 1386.5 |

### Outputs and the block space to spend them, if the pool found every main block

| population | K | outputs/block | max | new outputs/day | block space to spend them | block space to create them |
|---|---|---|---|---|---|---|
| alljoin | 16 | 4.9 | 6 | 6,990 | 3 % | 0.1 % |
| alljoin | 32 | 7.8 | 9 | 11,162 | 5 % | 0.2 % |
| alljoin | 64 | 13.6 | 16 | 19,611 | 9 % | 0.3 % |
| alljoin | 128 | 20.4 | 24 | 29,428 | 14 % | 0.4 % |
| alljoin | 256 | 29.2 | 33 | 42,061 | 20 % | 0.6 % |
| flat128 | 16 | 16.9 | 17 | 24,294 | 11 % | 0.4 % |
| flat128 | 32 | 32.7 | 33 | 47,150 | 22 % | 0.7 % |
| flat128 | 64 | 64.5 | 65 | 92,870 | 44 % | 1.4 % |
| flat128 | 128 | 119.8 | 122 | 172,580 | 81 % | 2.5 % |
| flat128 | 256 | 128.0 | 128 | 184,320 | 87 % | 2.7 % |
| flat400 | 16 | 17.0 | 17 | 24,422 | 12 % | 0.4 % |
| flat400 | 32 | 32.9 | 33 | 47,410 | 22 % | 0.7 % |
| flat400 | 64 | 64.8 | 65 | 93,369 | 44 % | 1.4 % |
| flat400 | 128 | 128.7 | 129 | 185,303 | 87 % | 2.7 % |
| flat400 | 256 | 255.7 | 257 | 368,254 | 174 % | 5.4 % |

Spending one P2PQH output takes about 1,357 vB of a block's 200,000 vB, so the share of block space needed to spend a block's payouts one by one is outputs × 1,357 / 200,000.

(75 s)
