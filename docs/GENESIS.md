# The genesis ceremony

How the main network's genesis block, the launch block, got its message and time ([GEN-1], SPEC §6.1,
`docs/LAUNCH.md`, "The launch block"), and how anyone can check it. The tool is `scripts/genesis_ceremony.sh`,
which wraps `crates/ltr-consensus/examples/mine_genesis.rs`.

**Status.** Held on 2026-12-12 for main. The launch block is final:

| | |
|---|---|
| time | `1797292800`, 2026-12-15T00:00:00Z, the launch |
| message (70 bytes) | `Lataris genesis 2026-12-15: post-quantum sound money, every coin mined` |
| bits, nonce | `0x1f00ffff`, 0 (genesis is not mined, ADR 0022) |
| hash | `83826e4be87df7c921cbb1a81dbcb989f5c25a694f6474a6a21669232f77de06` |
| result file | `contrib/genesis/main-result.json` |

The message is the project's own launch headline in SPEC §6.1's form (`Lataris genesis <date>: <headline>`), not
a quote from a publication: the block was fixed three days before launch, when no launch-day headline existed.
What dates main instead is its genesis time. Block 1 must be later than genesis ([BLK-7]) and at most two hours
ahead of a node's clock ([BLK-8]), so no node accepts a main block before 2026-12-14T22:00:01Z, and a chain mined
ahead in secret can only be published as its block times come due. Its first 4,320 blocks pay no subsidy either
(ADR 0013).

Devnet and regtest keep the test networks' genesis (2026-12-05, the 73-byte message
`Lataris genesis 2026-12-06: post-quantum sound money, ML-DSA-65 + SHA-256`), so the testnet's chain and every
regtest fixture stay as they are.

**What is fixed, and what the ceremony sets.** The code and SPEC §6.1 fix the block's layout, each network's
genesis `bits` and `pow_limit`, and every other parameter (below). The ceremony sets main's launch time and the
exact wording of its message; they give main's genesis hash. All of it is published with the source and the
result file, so anyone can check it.

## Checking the launch block
Anyone can check the launch block with Python 3 and the repository, without a Rust build:
```sh
scripts/genesis_ceremony.sh --verify contrib/genesis/main-result.json   # the published result
scripts/genesis_ceremony.sh --verify-current                            # the three blocks SPEC §6.1 states
```
Both rebuild each block from SPEC §1–§3 and §6 and print its hash; the launch block must hash to
`83826e4be87df7c921cbb1a81dbcb989f5c25a694f6474a6a21669232f77de06`. A running node gives the same answer:
`lataris-cli getblockhash 0` on main (the default network). Two more implementations reproduce it:
`crates/ltr-consensus/src/params.rs` (`genesis_hashes_are_pinned`) and the independent
`scripts/vectors/consensus_ref.py` (`testdata/consensus/consensus.json`, checked by
`crates/ltr-consensus/tests/consensus_vectors.rs`).

## What changes, and what does not
A genesis block is SPEC §6.1's fixed layout: version 1, a zero parent, one coinbase whose witness is the
network's name and whose only output is a data carrier ([LOCK-1]) holding the message, the network's genesis
`bits`, the time, and nonce 0. A ceremony changes main's:
- **message** and **time**;
- so main's **genesis hash**.

It does not change the `bits`, `pow_limit`, ports, magic, subsidy or any other parameter, nor the test networks'
genesis. Main gets a new genesis hash, and with it a new sighash domain (§5): signatures and PSLTs ([WAL-4]) made
for the old main genesis are not valid for the new one.

## Changing the headline before launch
The launch block above is final. Should the headline still change before main's first block (to quote a
publication of launch day, for example), the steps below replace it. Afterwards they cannot: a new genesis is a
new network.

1. **Choose the headline.** The message must be printable ASCII (no curly quotes or accents: it becomes a Rust
   byte string), without a double quote `"` or a backtick (SPEC §6.1 quotes the message in a code span that
   `--verify` reads back; use single quotes `'` instead), and at most 80 bytes, the data-carrier limit
   ([LOCK-1]). The script refuses anything else. With the prefix `Lataris genesis <date>: `, the headline gets
   about 52 characters. Record the publication, its date and a link, and an archived copy.
2. **Choose the time:** the launch, in whole seconds since 1970 (`1797292800` today). A time in the future is
   allowed: no node accepts block 1 until 7,199 s before it, which the script prints.
3. **Build** (heavy: it runs `cargo run --release` through `scripts/heavy.sh`, the machine-wide lock):
   ```sh
   scripts/genesis_ceremony.sh --headline 'Lataris genesis 2026-12-15: ...' --time 1797292800 \
       --out genesis-result.json --patch genesis.patch
   ```
   `mine_genesis` first checks that its own block builder reproduces the genesis blocks of `params.rs`, then
   builds main's block for the new message and time and prints its hash. The script checks the result
   independently (below), writes it to `--out`, and prints the exact diff for
   `crates/ltr-consensus/src/params.rs`, `docs/SPEC.md` §6.1 and `scripts/vectors/consensus_ref.py`, also
   written to `--patch`. **It edits no tracked file.** Before printing the diff, it reads the patched SPEC and
   Python reference back the way `--verify` and `--verify-current` will, and writes nothing if they would not
   give the new values (`scripts/genesis_ceremony.sh --self-test` runs the same round trip on sample messages, in
   a second). It ends with a list of every other file that names main's old message, time or hash.
4. **Check on another machine, by another person:** `scripts/genesis_ceremony.sh --verify genesis-result.json`.
5. **Apply** the diff in one commit (`git apply genesis.patch`), replace `contrib/genesis/main-result.json` with
   the new result, then deal with every file on the list (this page and `docs/LAUNCH.md` name the hash). The
   vector files must be generated again, never edited by hand:
   ```sh
   python3 -I scripts/vectors/consensus_ref.py                         # testdata/consensus/consensus.json
   scripts/heavy.sh cargo run -p ltr-chain --example rule_vectors > testdata/consensus/rules.json
   scripts/randomx_cross.sh --write-oracle                             # pow_oracle.json, from go-randomx
   python3 -I scripts/vectors/rules_check.py                           # the independent check of them
   ```
   Then the full gate, `scripts/check.sh`.
6. **Publish** the hash with the source, the headline's source and the result file (`docs/LAUNCH.md`,
   "Launch checklist", step 4). Anyone can then repeat step 4.

## What `--verify` checks
The checks are Python inside the script, written from SPEC §1–§3 and §6, sharing no code with the node. For
each block it checks (main's in a result file; all three for `--verify-current`) it:
- rebuilds the genesis block from the message, time, bits and nonce (the coinbase's base and wire
  encodings, its txid and wtxid with the tagged hashes of [HASH-1] and [TX-1], the 120-byte header), and
  takes its id with SHA256d ([HASH-3]);
- checks that the bits are SPEC §6.1's genesis bits for that network and that their target is not above
  the network's `pow_limit`;
- checks that the nonce is 0 and that the id equals the one in the file.

Genesis is exempt from proof of work ([GEN-1]) and is **not mined** (ADR 0022): mining it under its own id would
be circular, since its id is the RandomX key of the blocks after it ([POW-2]). Each network's genesis block
has nonce 0, and the ceremony only builds the blocks and checks them; it takes seconds.

## What the ceremony does not give
- A block whose message quotes a headline was made after the headline appeared. Main's message quotes none
  (above), so main's dating rests on its genesis time and the launch rules (`docs/LAUNCH.md`, ADR 0013).
  It says nothing about who mines after the launch; the launch rules handle that.
- It does not choose or check a headline's source; people do.
- It does not check the code that builds the block: the block builder and the Python checks are in the
  repository, and anyone can read and rerun them.
