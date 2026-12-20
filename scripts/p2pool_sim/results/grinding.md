## Grinding the lottery

Linear model, 4 runs per row of two days after a 12-hour start, base seed 20261220, K = 128, window 4,320. A grinder with 30 % of the pool against the `small` tail. Before hashing each of its shares, the grinder knows the lottery seed (it depends on the parent alone) and evaluates every choice it has: which of its locks is the finder, and which eligible uncles to name (honest orphans of the tail, up to 3). It keeps the choice that pays its own locks most if the share is a block. With small locks, the grinder sends 1 % of the pool's work to them so that they sit in the pot.

Gain = the grinder's extra expected reward over always choosing its main lock and every uncle, as a share of its fair reward. Honest pot ratio = what the tail's pot locks receive in the grinder's blocks under the chosen draw, against the default draw (1 = the lottery stays fair to them).

| lever | gain, rule as proposed | gain, parent-fixed lottery | honest pot ratio |
|---|---|---|---|
| uncles, 0.05 eligible per share | 0.00 ± 0.00 % | 0.00 ± 0.00 % | 1.000 ± 0.000 |
| uncles, 1 eligible per share | 0.00 ± 0.00 % | 0.00 ± 0.00 % | 1.000 ± 0.000 |
| lock: 4 small locks | 0.02 ± 0.01 % | 0.00 ± 0.00 % | 0.998 ± 0.000 |
| lock: 16 small locks | 0.37 ± 0.03 % | 0.00 ± 0.00 % | 0.965 ± 0.003 |
| both: 16 small locks, 1 uncle | 1.00 ± 0.07 % | 0.00 ± 0.00 % | 0.951 ± 0.004 |

(118 s)
