## Block withholding

A share that meets the main target gets weight only with its block public (design §7.3), so a miner cannot keep a block and be paid for its share. It can still discard its shares that meet the main target and publish the others, which is the classic block-withholding attack on any pool: it is paid for its other shares and contributes no blocks. Steady state after main's difficulty has adjusted (main's half-life is two days; before that, withholding only loses). Ratio = the attacker's reward against mining honestly with the same hash rate; `x` = the part of its hash rate it puts into the pool (the rest mines solo).

| pool's honest hash | other miners | attacker | ratio, all of it in the pool | best x | ratio at best x |
|---|---|---|---|---|---|
| 90% | 0% | 10% | 0.833 | 0.00 | 1.0000 |
| 70% | 0% | 30% | 0.833 | 0.27 | 1.0242 |
| 50% | 0% | 50% | 0.833 | 0.37 | 1.0705 |
| 30% | 0% | 70% | 0.833 | 0.41 | 1.1008 |
| 30% | 60% | 10% | 0.787 | 0.08 | 1.0020 |
| 30% | 40% | 30% | 0.663 | 0.17 | 1.0196 |
| 30% | 20% | 50% | 0.675 | 0.24 | 1.0474 |

Monte Carlo check (pool 30 %, others 40 %, attacker 30 % with half in the pool; 20 days, 8 runs, base seed 20261220): ratio 0.9626 ± 0.0087 against 0.9573 computed.

(1 s)
