# The genesis ceremony

How the main network's genesis block gets its launch-day headline ([GEN-1], SPEC §6.1, `docs/LAUNCH.md`,
"A dated genesis"), and how anyone can check the result. The tool is `scripts/genesis_ceremony.sh`, which wraps
`crates/ltr-consensus/examples/mine_genesis.rs`.

**Status.** No ceremony has been held. The genesis blocks in SPEC §6.1 today carry a placeholder message
(`"Lataris genesis 2026-12-06: post-quantum sound money, ML-DSA-65 + SHA-256"`) and the time 2026-12-05. They
are not the main network's genesis.

**What is fixed, and what the ceremony sets.** The code and SPEC §6.1 fix the block's layout, each network's
genesis `bits` and `pow_limit`, and every other parameter (below). The public ceremony sets the rest: the
launch date and with it the block's time, the publication the headline comes from, and the exact wording of
the message (step 1); mining then finds the three nonces, which give the three genesis hashes. All of it is
published with the result (step 6), so anyone can check it.

## What changes, and what does not
A genesis block is SPEC §6.1's fixed layout: version 1, a zero parent, one coinbase whose witness is the
network's name and whose only output is a data carrier ([LOCK-1]) holding the message, the network's genesis
`bits`, the time, and a nonce found by mining. The ceremony changes:
- the **message** (the same on main, devnet and regtest) and the **time**;
- so the three **nonces** and the three **genesis hashes**.

It does not change the `bits`, `pow_limit`, ports, magic, subsidy or any other parameter. Every network gets
a new genesis hash, and with it a new sighash domain (§5): signatures, PSLTs ([WAL-4]) and message
signatures ([WAL-11]) made for the old genesis are not valid for the new one. Devnet and regtest change too,
because the message is shared. Nothing that holds value exists on any of them.

## The steps
1. **Choose the headline on launch day.** It must be a public headline that could not be known before that
   day. The message must be printable ASCII (no curly quotes or accents: it becomes a Rust byte string),
   without a double quote `"` or a backtick (SPEC §6.1 quotes the message in a code span that `--verify`
   reads back; use single quotes `'` instead), and at most 80 bytes, the data-carrier limit ([LOCK-1]). The
   script refuses anything else before mining. A form such as
   `Lataris genesis <date>: <headline>` is a proposal, not a rule; with the prefix, the headline gets about
   55 characters, so it may have to be shortened, and the shortening is part of what is published. Record the
   publication, its date and a link, and an archived copy.
2. **Choose the time:** launch day, in whole seconds since 1970. It may not be in the future, because block 1
   must be later than genesis ([BLK-7]); the script warns when it is more than a week old.
3. **Mine** (heavy: it runs `cargo run --release` through `scripts/heavy.sh`, the machine-wide lock):
   ```sh
   scripts/genesis_ceremony.sh --headline 'Lataris genesis 2027-..-..: ...' --time <unix seconds> \
       --threads 4 --out genesis-result.json --patch genesis.patch
   ```
   `mine_genesis` first checks that its own block builder reproduces the genesis blocks of `params.rs`
   for today's message, time and nonces, then searches each network's nonces upwards from 0 and prints the
   smallest that meets the genesis bits, with the hash. The script then checks the result independently
   (below), writes it to `--out`, and prints the exact diff for `crates/ltr-consensus/src/params.rs`,
   `docs/SPEC.md` §6.1 and `scripts/vectors/consensus_ref.py`, also written to `--patch`. **It edits no
   tracked file.** Before printing the diff, it reads the patched SPEC and Python reference back the way
   `--verify` and `--verify-current` will, and writes nothing if they would not give the new values
   (`scripts/genesis_ceremony.sh --self-test` runs the same round trip on sample messages, in a second). It
   ends with a list of every other file that names the old message, time or hashes.
4. **Check on another machine, by another person:**
   ```sh
   scripts/genesis_ceremony.sh --verify genesis-result.json
   ```
   This needs only Python 3 and the repository, not a Rust build.
5. **Apply** the diff in one commit (`git apply genesis.patch`), then deal with every file on the list.
   The list is a text search: some entries are only test constants that happen to equal the old time (the
   miner's hasher test, `asert.rs`'s test constant, a formatting test), which may stay. The vector files
   must be generated again, never edited by hand:
   ```sh
   python3 -I scripts/vectors/consensus_ref.py                         # testdata/consensus/consensus.json
   scripts/heavy.sh cargo run -p ltr-chain --example rule_vectors > testdata/consensus/rules.json
   python3 -I scripts/vectors/rules_check.py                           # the independent check of them
   ```
   Then the full gate, `scripts/check.sh`.
6. **Publish** the three hashes with the source, the headline's source and the result file, as
   `docs/LAUNCH.md` (Before mainnet, 4) asks. Anyone can then repeat step 4.

## What `--verify` checks
The checks are Python inside the script, written from SPEC §1–§3 and §6, sharing no code with the node. For
each network of the result file it:
- rebuilds the genesis block from the message, time, bits and nonce (the coinbase's base and wire
  encodings, its txid and wtxid with the tagged hashes of [HASH-1] and [TX-1], the 120-byte header), and
  hashes it with SHA256d ([HASH-3]);
- checks that the bits are SPEC §6.1's genesis bits for that network and that their target is not above
  the network's `pow_limit`;
- checks that the hash, read big-endian ([CONV-3]), meets the target, and equals the hash in the file;
- for a nonce of at most 200,000 (regtest's), checks that no smaller nonce works. Main's and devnet's
  nonces are normally far larger; there it does not search, so "smallest" rests on the miner. The
  smallest nonce is a convention, not a rule: any nonce that meets the target makes a valid block.

`scripts/genesis_ceremony.sh --verify-current` runs the same checks on the genesis blocks SPEC §6.1 states
today. It passes on the placeholder blocks (main nonce 57,865,469, devnet 169,624,456, regtest 0).

## How long it takes
Each nonce is one SHA256d of the 120-byte header. The expected number of tries is about 2^256 divided by the
target: about 2^24 (17 million) for main's genesis bits `0x1e00ffff`, about 2^28 (268 million) for the
devnet's `0x1d0fffff`, and 1 or 2 for regtest. The placeholder's nonces (58 and 170 million) are of that
order. The time depends on the machine and thread count; the miner reports none.

**Dry run.** `scripts/genesis_ceremony.sh --headline "Ceremony dry run, not a real headline
2026-12-07" --time 1796601600 --threads 4` runs the whole procedure with a test message: main nonce
24,031,596, devnet 133,339,544, regtest 1. The independent check passed, `--verify` on the result file passed
again on its own, and `git apply --check` accepted the printed diff (it was not applied). This shows that the
steps work end to end, from mining to a diff ready to apply; that message is a test, not a genesis. The run's
wall time (about 15 minutes, most of it spent waiting behind other jobs for the lock of `scripts/heavy.sh`)
says little about mining speed.

## What the ceremony does not give
- It shows one thing about time: a block whose message quotes a headline was mined after the headline
  appeared, so no chain on top of it can be older. It says nothing about who mines after that moment; the
  launch rules handle that (`docs/LAUNCH.md`, ADR 0013).
- It does not choose or check the headline's source; people do.
- It is not an audit. The block builder, the Python checks and this procedure are reviewed as part of
  ticket T-1 like everything else.
