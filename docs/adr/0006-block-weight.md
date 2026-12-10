# ADR 0006: Block weight limit of 16,000,000 WU with a 4× witness discount
Status: accepted (2026-12-05); main's and the devnet's limit superseded by ADR 0011 (800,000 WU per one-minute
block, amendment 1). 16,000,000 WU remains regtest's limit and the largest any network may use.

**Decision.** Weight = 4 × base bytes + witness bytes; at most 16,000,000 WU per block.

**Throughput math.** A 1-input, 2-output P2PQH transaction is about 134 base bytes (536 WU) plus a 5,263-byte witness
(public key 1,952 + signature 3,309 + framing) ≈ 5,800 WU. A 4M WU limit would hold about 690 such tx per block (about 1.1 tx/s at
the 10-minute interval assumed here). At 16M WU it is about 2,750 tx per block (about 4.6 tx/s), with a worst-case block of about 16 MB, which
is mostly prunable witness data.

**Verification cost.** Every signature costs at least 3,309 witness WU, so at most about 4,800 signatures per block.
ML-DSA-65 verifies in well under 0.2 ms per signature on one core, so a block costs under 1 s single-threaded,
and much less with parallel verification. No separate sigop limit is needed.
