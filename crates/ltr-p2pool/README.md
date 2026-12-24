# Share chain (`crates/ltr-p2pool`)

The core of a mining pool with no operator and no fee, as [docs/design/p2pool.md](../../docs/design/p2pool.md)
proposes it: Stage 1 of its build plan (§14), without any network. It is a design proposal, not a rule of
Lataris: every block it describes is an ordinary block, and no Lataris node needs it.

| Module | What it does |
|---|---|
| `params` | The share chain's parameters, their 43-byte encoding, the chain id, `genesis_bits` from the expected hash rate (§17, §5.1, §5.3) |
| `share` | `ShareData` and `Share`: exact encodings and limits (4 uncles, 34-byte payout locks, 37–100-byte witness item, 12-hash branches, 4,096 transactions, the 143,360-byte message bound), the commitment `c` and the witness item (§5.1, §5.2) |
| `target` | The share target: ASERT ([DIFF-1]'s code) anchored at share height 1, the floor, the ceiling; a share's weight (§5.3) |
| `split` | Credits and windows, `K_eff`, the split of a coinbase and the lottery in seed order, in exact integers (§5.4, §6.1–§6.4) |
| `coinbase` | The coinbase a share pays, merkle branches, template trimming (§5.2, §6.2, §6.3) |
| `chain` | `ShareChain`: validates each share against its parent, uncles and main parent in the order of §7.1, keeps windows incrementally, picks the best share (§5.4–§5.7) |

```rust
use ltr_p2pool::{ChainParams, ShareChain};

let mut chain = ShareChain::new(ChainParams::testnet(), &network_genesis_id);
// A miner: the share and block to hash for a template (parent, main parent, payout lock, uncles, time…).
let (share, block) = chain.build(&template)?;
// A node: validate a decoded share; `main` answers for the main header tree, `pow` is the RandomX engine.
match chain.accept(share, &main, pow, now) {
    Ok(accepted) => { /* accepted.is_block: submit the block too */ }
    Err(rejection) => { /* Wait(…) is tried again later; Invalid { .. } is not */ }
}
```

The tests prove the checklist of the design's §18.10 and the rules of its §18.11 with exact values, and the vectors in
`testdata/p2pool/p2pool.json` are written by an independent Python reference, `scripts/vectors/p2pool_ref.py`
(`--check` recomputes them; `scripts/check.sh` and CI run it).

Not here (Stage 2 onward): transport, messages, sync, relay, the proof-of-work budgets, the full-block rule of §7.3,
`ltr-miner --p2pool`, the apps.
