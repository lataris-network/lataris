## Grinding the lottery through the choice of parent

Linear model, 4 runs per row of two days after a 12-hour start, base seed 20261220, K = 64, window 4,320, the lottery over the parent's window (design §6.2). A grinder with 30 % of the pool against the `small` tail. Before hashing each of its shares it evaluates the draw of every parent it can take: the tip, or the tip's parent or grandparent (its share is then orphaned and named as an uncle, losing 20 % of its weight, which is worth 0.2 × V in the units of one block's payout), and in some rows a second tip of equal work (a natural fork, free to take). It keeps the parent that pays its own locks most net of that cost. Pot order: by lock encoding (the first version) or by a hash of the seed and the lock (design §6.4 now).

Gain = the grinder's extra expected reward, net of the 20 % it loses on each switch, as a share of its fair reward. Switches = the share of its shares mined on a parent other than the tip. Honest pot ratio = what the tail's pot locks receive in the grinder's blocks under the chosen draw against the tip's draw.

| grinder's locks | parents it can take | pot order | gain | switches | honest pot ratio |
|---|---|---|---|---|---|
| one direct lock + 16 small locks (1 % of the pool) | tip, tip − 1, tip − 2 | lock encoding | 0.00 ± 0.00 % | 0.00 % | 1.000 ± 0.000 |
| one direct lock + 16 small locks (1 % of the pool) | tip, tip − 1, tip − 2 | seed | 0.00 ± 0.00 % | 0.00 % | 1.000 ± 0.000 |
| one direct lock + 16 small locks (1 % of the pool) | the same, and a free equal tip 4 % of the time | lock encoding | 0.02 ± 0.00 % | 1.57 % | 0.998 ± 0.000 |
| one direct lock + 16 small locks (1 % of the pool) | the same, and a free equal tip 4 % of the time | seed | 0.02 ± 0.01 % | 1.55 % | 0.998 ± 0.001 |
| 64 pot locks (all its 30 %) | tip, tip − 1, tip − 2 | lock encoding | 0.00 ± 0.00 % | 0.00 % | 1.000 ± 0.000 |
| 64 pot locks (all its 30 %) | tip, tip − 1, tip − 2 | seed | 0.00 ± 0.00 % | 0.00 % | 1.000 ± 0.000 |
| 64 pot locks (all its 30 %) | the same, and a free equal tip 4 % of the time | lock encoding | 0.06 ± 0.01 % | 1.85 % | 0.994 ± 0.001 |
| 64 pot locks (all its 30 %) | the same, and a free equal tip 4 % of the time | seed | 0.07 ± 0.02 % | 2.02 % | 0.993 ± 0.001 |

Constructed layout (3000 draws per row): the pot is the whole window; the grinder holds 30 % of it in 64 locks, each placed at the start of one point spacing (a placement the lock-encoding order allows to anyone who picks its addresses and the work on each); its reward against its fair 30 %:

| pot order | parents it can take | reward / fair |
|---|---|---|
| lock encoding | tip only | 1.026 |
| lock encoding | tip, tip − 1, tip − 2 | 1.974 |
| seed | tip only | 0.996 |
| seed | tip, tip − 1, tip − 2 | 0.997 |

(62 s)
