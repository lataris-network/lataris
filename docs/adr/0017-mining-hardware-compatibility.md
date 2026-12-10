# ADR 0017: Mining hardware: today's SHA-256 ASICs cannot mine the 120-byte header
Status: **accepted** (2026-12-06): **option A**, keep the 120-byte header. Found while planning a Stratum
v1 proxy that an earlier review proposed; it corrects assumptions in that review (the windfall figures of
finding R-01, and finding R-02) and in ADR 0014.

**Fact (verified from the encoding).** The Lataris header is 120 bytes: `version (4) ‖ prev (32) ‖ merkle
(32) ‖ witness_root (32) ‖ time (u64) ‖ bits (4) ‖ nonce (u64)` ([HASH-3], `ltr-miner/src/hasher.rs`). Its
first SHA-256 takes three compressions: bytes 0–63, bytes 64–119 (which hold the nonce), and a block of
padding alone. Today's SHA-256 mining chips are built for an 80-byte header: they are given the midstate of
its first 64 bytes and 12 more bytes, and search a 32-bit nonce at byte 76 of an 80-byte message, with that
message's padding wired in. Stratum v1 jobs describe exactly that header. So:
- **No SHA-256 ASIC sold today can mine Lataris**, and the SHA-256 hash power for rent (sold as ASIC time)
  cannot be pointed at it. Mining is by CPUs, GPUs and FPGAs until someone builds a chip for this header.
- **A Stratum v1 proxy is not useful:** its jobs cannot carry `witness_root` or the 64-bit
  time and nonce. Pools for this header need their own job format (or Stratum v2 with a custom header).

**What this changes.**
- R-01: the launch ramp (ADR 0013) is still right (GPU farms, botnets and later chips), but the early
  windfall figures computed for 200 TH/s–1 EH/s ASICs describe a future, not launch day. The simulation
  covered those rates, so the ramp also protects against them.
- R-02 / ADR 0014: renting SHA-256 ASIC time does not threaten Lataris today; renting GPUs and botnets does,
  and so does the first maker of a Lataris chip. Merged mining (ADR 0014's option) proves work with
  *the parent chain's* 80-byte header, so it would bring ASICs in, and with them the rental threat.

**Options.**
| | A. Keep the 120-byte header | B. An 80-byte proof-of-work header in the layout today's chips hash | C. Merged mining (ADR 0014) |
|---|---|---|---|
| Idea | As now: SHA-256d, but not ASIC-compatible | Hash only `version ‖ prev ‖ commit ‖ time32 ‖ bits ‖ nonce32`, where `commit = TaggedHash(merkle ‖ witness_root)`; extra nonce in the coinbase | pools of an established SHA-256 chain commit to Lataris blocks |
| Miners at launch | CPUs, GPUs, FPGAs: easy for anyone to start, a fairer start | the whole SHA-256 ASIC fleet, through ordinary Stratum v1 | that chain's pools that opt in |
| Attack cost | GPU and botnet rental; a custom chip later | small: rentable ASIC hash power far above Lataris's (R-02 at full strength) | follows the joined pools |
| Ecosystem | Lataris-specific miners and pool software | existing pools, firmware, Stratum v1 | pool software changes |
| Consensus change | none | header format, 32-bit time (year 2106) and nonce | new proof format |

**Recommendation.** Decide before mainnet, with the R-02 attack-cost model. **A** gives the fairer launch
and the smaller attack surface now, at the price of an ecosystem that must be built (the CPU miner and
`getblocktemplate` exist; a reference pool and a GPU miner would follow); it also means the project
should stop saying that existing SHA-256 miners can join. **B** trades security for adoption and should
only be chosen together with C or a strong reason to want the ASIC fleet.

**Decision (2026-12-06): A.** The header stays as [HASH-3] defines it. Consequences:
- The Stratum v1 proxy is dropped. Pools need a Lataris job format; a reference pool (`docs/POOL.md`) and a
  GPU miner (`docs/MINING.md`) were built after the CPU miner and `getblocktemplate`.
- No document, page or announcement may say that existing SHA-256 ASICs or SHA-256 pools can mine Lataris.
- Merged mining (C, ADR 0014) is not pursued; it would bring the rentable ASIC fleet in.
- The attack model of ADR 0014 / R-02 is GPU and botnet rental, and later a Lataris-specific chip.
