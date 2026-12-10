# ADR 0012: Compact block relay
Status: **accepted** (2026-12-06). It is a prerequisite of ADR 0011 (one-minute blocks).

**Decision.** Blocks travel between peers as compact blocks ([P2P-17]):
- the header, with a random nonce;
- a 6-byte short id per transaction;
- the coinbase in full.

The receiver rebuilds the block from its mempool and asks only for what it lacks. Up to 3 outbound peers
are asked to push new blocks as compact blocks at once ("high bandwidth"). Other peers that speak it
fetch the block on the tip in compact form after the usual `headers` announcement. Protocol version 2
signals the feature; peers speaking version 1 keep getting full blocks.

**Why.**
- *Most bytes are already there.* A single-input payment is about 5.4 KB, nearly all its ML-DSA-65
  witness, and every node has usually received it already through transaction relay. Sending a block of
  300 payments in full repeats about 1.6 MB the receiver has. As a compact block it is about 2 KB.
- *Propagation sets the stale rate.* With one-minute blocks, each second a block takes to reach the miners
  costs about 1.6% in stale blocks (ADR 0011). A compact block needs one round trip when the mempools
  agree, and two when they don't.

**Choices, and the alternative to each.**

| Choice | Lataris | Alternative | Why |
|---|---|---|---|
| Short id | the first 6 bytes of `TaggedHash("LTR/cmpct", header ‖ nonce ‖ wtxid)` | SipHash-2-4 with a key derived from the header and nonce | Only SHA-256, which the node already depends on. `header ‖ nonce` is exactly two SHA-256 blocks after the tag prefix, so each short id costs one compression from a shared state. Matching a mempool of 50,000 transactions takes a few milliseconds |
| High-bandwidth push | after the block has fully connected | after checking the header and proof of work, before full validation | Simpler and safer: a peer never relays a block that fails validation, so no exception is needed in the misbehaviour rules. Most signatures are already in the signature cache ([POL-10]), so full validation adds milliseconds |
| Choosing high-bandwidth peers | the first 3 outbound or manual connections | the 3 peers that most recently delivered a new block first | Simpler. Revisit with the propagation measurement of ADR 0011 |
| Short ids by | wtxid | txid | Witness malleation can't make a rebuilt block differ from the sender's |

**Collisions.**
- Two transactions in the receiver's pool with the same 48-bit short id leave that position empty, so it is
  fetched with `getblocktxn`.
- If a short id matches a transaction the sender didn't include, the merkle root check catches it, and
  the block is fetched in full. The sender is not penalised.
- With 50,000 mempool transactions and 300 short ids, a false match happens about once in 2^48 / (50,000
  × 300), that is once in about 19 million blocks.
- The per-block random nonce means a collision someone crafts for one peer does not work for another.

**Limits.**
- At most 3 blocks are rebuilt at a time.
- `getblocktxn` is answered only for blocks within 10 of the tip, so it can't be used to read old blocks
  cheaply.
- All new messages have caps ([P2P-1]) and are covered by the `p2p_message` fuzz target.

**Tests.**
- Unit tests: encoding, reconstruction, missing transactions, collisions and malformed messages
  (`crates/ltr-p2p/src/cmpct.rs`).
- Network tests (`crates/ltr-p2p/tests/net.rs`):
  - a block of known payments reaches a peer in under a fifth of its size;
  - a hand-driven peer is pushed `cmpctblock`, is served by `getblocktxn` and `getdata(kind 4)`, and gets a
    rebuilt block that needed `blocktxn` connected;
  - an index past the end is misbehaviour.
