# ADR 0005: ASERT (aserti3-2d) difficulty adjustment
Status: accepted (2026-12-05)

**Decision.** Per-block difficulty with the aserti3-2d algorithm (absolutely scheduled, exponentially rising
targets), anchored at block 1 (amended 2026-12-05; first anchored at genesis), integer arithmetic only. Half-life 2 days at 10-minute blocks, 30 minutes (1,800 s) on the 30-second devnet.

**Why.** A retarget once per fixed window of blocks responds slowly and oscillates when hash rate moves, which is
dangerous for a small or new network, where hash rate arrives and leaves in large steps. ASERT is absolutely
scheduled (no drift), depends only on the anchor and the latest block, can't be gamed by timestamp manipulation over a window, and has a precise
reference specification with test vectors.

**Amendment 1 (2026-12-05): anchor at block 1.** With a genesis anchor, the schedule starts at the genesis timestamp. A
devnet started a year after its genesis timestamp is a year behind schedule. Its difficulty stays at `pow_limit`
until about a million minimum-difficulty blocks catch the height up with the clock. Anchoring at the first mined
block makes every network, whenever it starts, begin at the genesis difficulty and stay on schedule from there.
The cost is that block 1's miner chooses the anchor time. [BLK-8] bounds that choice to 2 hours in the future,
which is 4 half-lives on the devnet (at most 16× harder, and it only hurts that miner's own network) and a
negligible amount on main.

**Amendment 2 (2026-12-05): devnet genesis difficulty.** Measured: one `ltr-miner` thread does 9.3 MH/s on the
build machine (SHA-NI), so the old devnet genesis bits `0x1e00ffff` (2^24 hashes) gave 1.8-second blocks, 16× too
fast, which ASERT with a 60-block half-life needs at least 240 blocks to absorb. The devnet genesis bits are now
`0x1d0fffff` (2^28 hashes, ≈ 29 s at one thread); `pow_limit` is unchanged. The devnet has no users, so
re-mining its genesis costs nothing; main-sim and regtest are unchanged.
