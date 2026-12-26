## A gap in the shares

One line of shares, no latency, a pool far above the floor. A column says how much of a gap the schedule counts; the rest of it is skipped. The clock is the latest time of all shares so far; where nothing is skipped, and where a column says so, it is the last share's own time. Base seed 20261220.

The whole pool stops and comes back: the pay of the 12 hours before, and of the first hour after for the same work (1 = the usual):

| pause | no gap skipped | 10 min | **30 min (built)** | 60 min |
|---|---|---|---|---|
| 1 h | 96 % / 1.05 | 99 % / 1.01 | 98 % / 1.02 | 96 % / 1.05 |
| 3 h | 88 % / 1.21 | 99 % / 1.01 | 98 % / 1.02 | 96 % / 1.05 |
| 6 h | 75 % / 1.58 | 99 % / 1.01 | 98 % / 1.02 | 96 % / 1.05 |
| 12 h | 53 % / 3.14 | 99 % / 1.01 | 98 % / 1.02 | 96 % / 1.05 |
| 24 h | 50 % / 3.46 | 99 % / 1.01 | 98 % / 1.02 | 96 % / 1.05 |

A part of the rate mines on through a pause of 12 hours: the same two, and the pay of that part's work:

| part | no gap skipped | 10 min | **30 min (built)** | 60 min |
|---|---|---|---|---|
| 0.2 % | 53 % / 3.12 / 1.74 | 69 % / 1.84 / 1.05 | 56 % / 2.77 / 1.42 | 54 % / 3.01 / 1.61 |
| 2 % | 54 % / 2.89 / 1.87 | 54 % / 2.89 / 1.87 | 54 % / 2.89 / 1.87 | 54 % / 2.89 / 1.87 |
| 10 % | 60 % / 2.28 / 1.53 | 60 % / 2.28 / 1.53 | 60 % / 2.28 / 1.53 | 60 % / 2.28 / 1.53 |
| 50 % | 82 % / 1.36 / 1.10 | 82 % / 1.36 / 1.10 | 82 % / 1.36 / 1.10 | 82 % / 1.36 / 1.10 |

The rate is lower for good: hours to the 1st, the 2nd and the 10th share and until shares are 30 s apart, median of 300 runs:

| left, after a pause of | no gap skipped | 10 min | **30 min (built)** | 60 min |
|---|---|---|---|---|
| 10 %, 0 h | 0.02 / 0.05 / 0.24 / 1.09 | 0.02 / 0.05 / 0.24 / 1.09 | 0.02 / 0.05 / 0.24 / 1.09 | 0.02 / 0.05 / 0.24 / 1.09 |
| 10 %, 12 h | 0.02 / 0.02 / 0.02 / 0.02 | 0.02 / 0.05 / 0.21 / 0.93 | 0.02 / 0.03 / 0.14 / 0.53 | 0.02 / 0.02 / 0.03 / 0.08 |
| 2 %, 0 h | 0.10 / 0.22 / 0.82 / 2.30 | 0.10 / 0.22 / 0.87 / 2.44 | 0.10 / 0.22 / 0.82 / 2.31 | 0.10 / 0.22 / 0.82 / 2.30 |
| 2 %, 12 h | 0.10 / 0.10 / 0.10 / 0.10 | 0.10 / 0.22 / 0.81 / 2.35 | 0.10 / 0.18 / 0.59 / 1.90 | 0.10 / 0.14 / 0.37 / 1.37 |
| 0.2 %, 0 h | 1.00 / 1.58 / 2.52 / 3.96 | 1.00 / 2.22 / 6.51 / 9.41 | 1.00 / 1.88 / 3.64 / 5.37 | 1.00 / 1.63 / 2.78 / 4.42 |
| 0.2 %, 12 h | 1.00 / 1.00 / 1.00 / 1.00 | 1.00 / 2.19 / 6.46 / 9.31 | 1.00 / 1.85 / 3.38 / 5.16 | 1.00 / 1.44 / 2.46 / 4.06 |

A party comes and goes for ten days: pay for the same work, the party's / the rest's:

| part, hours on / off | no gap skipped | 10 min | **30 min (built)** | 60 min |
|---|---|---|---|---|
| 50 %, 1 / 1 | 1.01 / 1.00 | 1.01 / 1.00 | 1.01 / 1.00 | 1.01 / 1.00 |
| 50 %, 1 / 6 | 1.04 / 0.99 | 1.04 / 0.99 | 1.04 / 0.99 | 1.04 / 0.99 |
| 50 %, 6 / 12 | 0.98 / 1.00 | 0.98 / 1.00 | 0.98 / 1.00 | 0.98 / 1.00 |
| 50 %, 12 / 12 | 0.99 / 1.01 | 0.99 / 1.01 | 0.99 / 1.01 | 0.99 / 1.01 |
| 90 %, 1 / 1 | 1.01 / 1.00 | 1.01 / 1.00 | 1.01 / 1.00 | 1.01 / 1.00 |
| 90 %, 1 / 6 | 1.02 / 0.98 | 1.02 / 0.98 | 1.02 / 0.98 | 1.02 / 0.98 |
| 90 %, 6 / 12 | 0.93 / 1.22 | 0.93 / 1.22 | 0.93 / 1.22 | 0.93 / 1.22 |
| 90 %, 12 / 12 | 0.96 / 1.17 | 0.96 / 1.17 | 0.96 / 1.17 | 0.96 / 1.17 |
| 99 %, 1 / 1 | 1.00 / 0.98 | 1.00 / 0.97 | 0.99 / 0.97 | 1.00 / 0.98 |
| 99 %, 1 / 6 | 1.00 / 0.92 | 1.00 / 0.96 | 0.99 / 0.91 | 1.00 / 0.92 |
| 99 %, 6 / 12 | 0.98 / 1.47 | 0.99 / 1.35 | 0.98 / 1.47 | 0.98 / 1.47 |
| 99 %, 12 / 12 | 1.00 / 1.35 | 1.00 / 1.26 | 1.00 / 1.36 | 1.00 / 1.34 |

The second share after a pause has the oldest header time allowed, one from before the pause: mean time to the next share, with the whole rate:

| pause | no gap skipped | 10 min | **30 min (built)** | 60 min | 30 min, by the parent's own time |
|---|---|---|---|---|---|
| 3 h | 10 s | 8 s | 5 s | 3 s | 327 s |
| 12 h | 10 s | 8 s | 5 s | 3 s | 3 years |
| 24 h | 10 s | 8 s | 5 s | 3 s | 45,621,939 years |

A party writes the oldest header time allowed, or the oldest and the newest in turn, for five days: mean time between shares (10 s is right), median and worst of 6 runs:

| the pool's rate, the party's part, times | no gap skipped | 10 min | **30 min (built)** | 60 min | 30 min, by the parent's own time |
|---|---|---|---|---|---|
| 100 %, 30 %, oldest | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s |
| 100 %, 30 %, in turn | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s |
| 100 %, 60 %, oldest | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (13.3) s |
| 100 %, 60 %, in turn | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s |
| 100 %, 90 %, oldest | 313.0 (314.9) s | 10.1 (10.1) s | 10.0 (10.0) s | 10.0 (10.0) s | 1,854.1 (1,945.9) s |
| 100 %, 90 %, in turn | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s | 10.0 (10.0) s |
| 2 %, 30 %, oldest | 10.2 (10.2) s | 10.3 (10.3) s | 10.2 (10.2) s | 10.2 (10.2) s | 10.2 (10.4) s |
| 2 %, 30 %, in turn | 10.2 (10.2) s | 10.3 (10.3) s | 10.2 (10.2) s | 10.2 (10.2) s | 10.2 (10.3) s |
| 2 %, 60 %, oldest | 10.2 (10.3) s | 10.3 (10.5) s | 10.2 (10.3) s | 10.2 (10.3) s | 20,571.4 (24,000.0) s |
| 2 %, 60 %, in turn | 10.2 (10.2) s | 10.3 (10.3) s | 10.2 (10.2) s | 10.2 (10.2) s | 21,600.0 (28,800.0) s |
| 2 %, 90 %, oldest | 1,046.0 (1,099.2) s | 11.2 (11.9) s | 10.5 (10.8) s | 10.3 (10.7) s | 13,935.5 (18,000.0) s |
| 2 %, 90 %, in turn | 10.2 (10.2) s | 10.3 (10.3) s | 10.2 (10.3) s | 10.2 (10.2) s | 22,736.8 (33,230.8) s |

A party hides a pause of 12 hours by header times that go up in steps: the pay of the 12 hours before, and of the party's first hour, mean of 12 runs:

| the party's part | no gap skipped | 10 min | **30 min (built)** | 60 min |
|---|---|---|---|---|
| 10 % | 53 % / 3.16 | 99 % / 1.01 | 98 % / 1.02 | 96 % / 1.05 |
| 30 % | 53 % / 3.14 | 99 % / 1.01 | 98 % / 1.03 | 95 % / 1.07 |
| 60 % | 53 % / 3.12 | 98 % / 1.02 | 95 % / 1.08 | 89 % / 1.20 |
| 90 % | 53 % / 3.13 | 92 % / 1.14 | 78 % / 1.69 | 67 % / 2.18 |

A pool that is too weak for a share in 10 s at the floor (6,554 H/s), and then stronger: the shares of the first day after (8,640 are usual), the shortest time that a window then takes (720 min are usual), and the time until shares are 9 s apart:

| rate before, for, rate after | the schedule falls behind without limit | **as far as the floor needs (built)** |
|---|---|---|
| 2 kH/s, 0.5 days, 100 kH/s | 12,348 / 110 min / 2.2 h | 9,348 / 602 min / 1.6 h |
| 2 kH/s, 7 days, 100 kH/s | 51,370 / 47 min / 9.8 h | 9,348 / 602 min / 1.6 h |
| 2 kH/s, 21 days, 100 kH/s | 131,833 / 47 min / 26.2 h | 9,348 / 602 min / 1.6 h |
| 2 kH/s, 21 days, 1,000 kH/s | 136,014 / 5 min / 4.0 h | 9,946 / 502 min / 1.7 h |

The whole pool stops for 12 hours, and a party is back a little earlier, alone, with header times in steps that are not skipped: the pay of the 12 hours before, of the party's work and of the first hour after for the same work (1 = the usual), and the party's work in usual shares:

| the party | the schedule | a pool of 10 MH/s | 1 MH/s | 100 kH/s |
|---|---|---|---|---|
| nobody | without limit | 98 % / – / 1.02 / 0 | 98 % / – / 1.02 / 0 | 98 % / – / 1.02 / 0 |
| nobody | **built** | 98 % / – / 1.02 / 0 | 98 % / – / 1.02 / 0 | 98 % / – / 1.02 / 0 |
| 1 % of the rate, an hour | without limit | 53 % / 1.34 / 3.14 / 3.60 | 53 % / 0.67 / 3.08 / 3.60 | 56 % / 0.29 / 2.19 / 3.58 |
| 1 % of the rate, an hour | **built** | 76 % / 1.06 / 1.55 / 3.60 | 83 % / 1.01 / 1.33 / 3.60 | 92 % / 1.00 / 1.13 / 3.58 |
| 10 %, ten minutes | without limit | 53 % / 2.14 / 3.13 / 6.00 | 53 % / 0.98 / 3.08 / 6.00 | 56 % / 0.31 / 2.21 / 5.94 |
| 10 %, ten minutes | **built** | 77 % / 1.14 / 1.50 / 5.99 | 84 % / 1.03 / 1.30 / 5.99 | 91 % / 1.00 / 1.13 / 5.95 |
| 10 %, an hour | without limit | 53 % / 3.14 / 3.02 / 35.95 | 53 % / 2.65 / 3.02 / 35.99 | 56 % / 0.60 / 2.37 / 35.96 |
| 10 %, an hour | **built** | 74 % / 1.41 / 1.62 / 35.96 | 81 % / 1.19 / 1.39 / 35.99 | 88 % / 1.05 / 1.21 / 35.91 |

(146 s)
