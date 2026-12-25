## Two chains without a common share in store

Work by the main block it was made on; a window is 720 main blocks. The pool runs for five windows, stops, and starts again with the rate it had; a private chain was made all the time. The part of the pool's rate it needs to take a node over, mean of 6 runs, base seed 20261220:

| pause | comparison | at its end | next share | +1 h | +6 h | lowest of 24 h |
|---|---|---|---|---|---|---|
| 6 h | the last window alone | 50.2 % | 50.2 % | 50.4 % | 50.6 % | 49.4 % |
| 6 h | from a window below the older best share | 67.1 % | 50.2 % | 50.4 % | 50.6 % | 49.5 % |
| 6 h | **as built, a running node** | 75.5 % | 75.5 % | 75.5 % | 75.7 % | 75.1 % |
| 6 h | **as built, a joining node** | 75.5 % | 75.5 % | 75.5 % | 75.7 % | 75.1 % |
| 12 h | the last window alone | 0.0 % | 0.0 % | 8.5 % | 51.2 % | 0.0 % |
| 12 h | from a window below the older best share | 50.0 % | 0.0 % | 8.5 % | 51.2 % | 1.4 % |
| 12 h | **as built, a running node** | 50.0 % | 50.0 % | 50.2 % | 51.3 % | 49.9 % |
| 12 h | **as built, a joining node** | 50.0 % | 50.0 % | 50.2 % | 51.3 % | 49.9 % |
| 18 h | the last window alone | 0.0 % | 0.0 % | 8.4 % | 49.5 % | 0.0 % |
| 18 h | from a window below the older best share | 40.0 % | 0.0 % | 8.4 % | 49.5 % | 1.4 % |
| 18 h | **as built, a running node** | 40.0 % | 40.0 % | 38.7 % | 49.5 % | 34.8 % |
| 18 h | **as built, a joining node** | 25.1 % | 25.1 % | 24.9 % | 49.5 % | 24.6 % |
| 24 h | the last window alone | 0.0 % | 0.0 % | 8.4 % | 50.1 % | 0.0 % |
| 24 h | from a window below the older best share | 33.2 % | 0.0 % | 8.4 % | 50.1 % | 1.4 % |
| 24 h | **as built, a running node** | 33.2 % | 33.2 % | 32.3 % | 50.1 % | 29.8 % |
| 24 h | **as built, a joining node** | 0.0 % | 0.0 % | 8.4 % | 50.1 % | 0.0 % |
| 48 h | the last window alone | 0.0 % | 0.0 % | 8.3 % | 49.9 % | 0.0 % |
| 48 h | from a window below the older best share | 20.1 % | 0.0 % | 8.3 % | 49.9 % | 1.4 % |
| 48 h | **as built, a running node** | 20.1 % | 20.1 % | 19.8 % | 49.9 % | 19.2 % |
| 48 h | **as built, a joining node** | 0.0 % | 0.0 % | 8.3 % | 49.9 % | 0.0 % |

Two parts of a pool that did not see each other for 26 hours meet again (60 runs):

| parts | of the rate before | one chain after (median) | worst | changes of one node, at most |
|---|---|---|---|---|
| 50 / 50 | 100 % | 0.2 h | 0.3 h | 2 |
| 55 / 45 | 100 % | 0.2 h | 0.2 h | 1 |
| 70 / 30 | 100 % | 0.2 h | 0.2 h | 1 |
| 50 / 50 | 80 % | 0.2 h | 0.3 h | 2 |
| 50 / 50 | 60 % | 1.4 h | 2.8 h | 2 |
| 50 / 50 | 40 % | 21.2 h | 23.3 h | 2 |
| 50 / 50 | 20 % | 80.2 h | 84.8 h | 2 |

A private chain beside a pool that never stops, for 60 days: the most it is worth at any time, the pool's chain = 1.

| part of the whole rate | most |
|---|---|
| 5 % | 0.06 |
| 10 % | 0.12 |
| 20 % | 0.26 |
| 30 % | 0.45 |
| 40 % | 0.71 |
| 45 % | 0.86 |
| 50 % | 1.06 |

Three chains of random pasts, 200,000 sets: a comparison from a window below the older best share leads a node round in a circle in 808 of them, the one built in 0.

(64 s)
