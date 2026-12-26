# Share chain (`crates/ltr-p2pool`)

The core of a mining pool with no operator and no fee, as [docs/design/p2pool.md](../../docs/design/p2pool.md)
proposes it: Stages 1 and 2 of its build plan (§14), the share chain and the share network, and the jobs of Stage 3.
`ltr-miner --p2pool` uses it on the test network and regtest ([docs/P2POOL.md](../../docs/P2POOL.md)). It is a design proposal, not a rule of Lataris: every block it describes is an ordinary block, and no Lataris
node needs it.

| Module | What it does |
|---|---|
| `params` | The share chain's parameters, their encoding of 65 bytes, or 101 with a start block, the chain id, `genesis_bits` from the expected hash rate (§17, §5.1, §5.3) |
| `share` | `ShareData` and `Share`: exact encodings and limits (4 uncles, 34-byte payout locks, 37–100-byte witness item, 12-hash branches, 4,096 transactions, 1,219 bytes at most), the commitment `c` and the witness item (§5.1, §5.2) |
| `target` | The share target: ASERT ([DIFF-1]'s code) from how many seconds the chain is behind its schedule, of a gap in the shares one half-life at most, the floor, the ceiling, and that a share at the ceiling does not move the schedule on; how far behind (`D`) and ahead (`A`) of its schedule a chain can be; a share's weight (§5.3) |
| `split` | Credits and windows, `K_eff`, the split of a coinbase and the lottery in seed order, in exact integers (§5.4, §6.1–§6.4) |
| `coinbase` | The coinbase a share pays, merkle branches, template trimming (§5.2, §6.2, §6.3) |
| `chain` | `ShareChain`: validates each share against its parent, uncles and main parent in the order of §7.1, keeps windows incrementally, picks the best share (§5.4–§5.7); loads another chain beside its own (§8.6) |
| `fork` | What a share chain is worth next to another that parts from it below what is kept (§5.5) |
| `disk` | The shares' file, and the refused blocks a node keeps for those who join (§7.3, §10) |
| `job` | What a miner hashes for its next share: one header with two targets, from the node's template and what the share chain decides (§5.3, §6.3, §7.3) |
| `main_chain`, `main_rpc` | What the pool asks of the main chain, and the answers of a Lataris node over its RPC |
| `net` | The share network (§8): transport, messages, `engine` (every rule, with no socket or clock of its own) `driver` (`Node`: threads and sockets) and `jobs` (`Jobs`: the job for now, and what becomes of what is found) |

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

Not here: the miner itself (`bins/ltr-miner`), the endpoint for other miners, the apps.
