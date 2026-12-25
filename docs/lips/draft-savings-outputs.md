# LIP draft: activating savings outputs (versions 0x03 and 0x04) on main and the testnet
- **Number:** none yet
- **Title:** Activating P2SLH (0x03) and hybrid (0x04) savings outputs on main and the public testnet by height
- **Type:** consensus (soft fork: it activates rules already written in SPEC §4), with policy, address and
  wallet parts
- **Status:** `Draft`. Nothing here is a rule of Lataris until the owner approves an activation height for a
  network. Decided elsewhere: the meanings of versions 0x03 and 0x04 (ADR 0016), the parameter set
  SLH-DSA-SHA2-128s, and the address form (ADR 0020, option A). Proposed here: activation by height, the testnet
  first, and the steps below. The heights and the open questions at the end are not decided.
- **Created:** 2026-12-20 (ADR 0016, path 2: "later, by soft fork"; ADR 0020)

**Nothing in this document is a rule of Lataris until the owner approves an activation height.** Until then,
on main and on the public testnet (devnet), versions 0x03 and 0x04 stay reserved ([LOCK-5]): valid and
anyone-can-spend by consensus, non-standard, and never created by wallets. This draft describes the code as it
was at commit `09c8b59`, and since then the gaps listed as closed under "Not yet built or tested".

## Motivation
Every coin on main is locked by ML-DSA-65 ([LOCK-2], [LOCK-3], [PT-SIG]). If lattice signatures, or their
implementation, ever fail, the rescue draft (`docs/lips/draft-rescue.md`) is the fallback, and it freezes the
coins whose holders cannot prove ownership. It is better that long-term savings never depend on one assumption.
ADR 0016 defines two output kinds for that:
- **P2SLH (0x03):** one SLH-DSA-SHA2-128s key (FIPS 205). It rests only on the hash function, the same
  assumption as proof of work and addresses.
- **Hybrid (0x04):** an ML-DSA-65 key and an SLH-DSA key, **both** signatures required. A hybrid coin stays
  safe while either scheme holds. This is the kind the wallet recommends.

Both kinds are specified, implemented and active on regtest from genesis. Main launched without them on
2026-12-14, so ADR 0016's path 1 (at genesis) is no longer possible. A soft fork by height (path 2) is the
remaining way to offer them on main.

## Specification (by reference: no new consensus rule)
This LIP adds no consensus rule text. It sets one network parameter on main and devnet, the one regtest
already sets:

| | main | devnet (public testnet) | regtest |
|---|---|---|---|
| `slh_dsa_activation` (§6.1) | today: none; proposed: `H_main` | today: none; proposed: `H_test` | 0 (unchanged) |

Both heights are parameters to be decided ("Deployment plan" proposes how to choose them). From that height,
the following rules apply on that network, as they already do on regtest:
- **[LOCK-6]** P2SLH spend: witness `[pk (32 B), sig (7,856 B)]`, `TaggedHash("LTR/p2slh", pk)` equal to the
  program, and **[SIG-5]** SLH-DSA-SHA2-128s verification in pure mode over `sighash(i)` with the context
  `"LATARIS/tx/v1"`.
- **[LOCK-7]** Hybrid spend: witness `[pk_ml (1,952 B), pk_slh (32 B), sig_ml (3,309 B), sig_slh (7,856 B)]`,
  `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)` equal to the program, and both [SIG-2] and [SIG-5] over the same
  sighash and context. The ML-DSA signature is checked first; when both fail, the failure is [SIG-2].
- **[HASH-2]** tags `LTR/p2slh` and `LTR/p2hyb` (already reserved). **[SIG-1]** is unchanged: the sighash
  already commits to each spent output's version and program.
- **[BLK-12]** checks [LOCK-6] and [LOCK-7] "where active", that is, in every block at or above the height.

Exact behaviour at the boundary, as the code implements it:
- A spend is judged by the rules of the height of the block that contains it (`Params::witness_rules(height)`,
  `crates/ltr-consensus/src/params.rs`; block connection in `crates/ltr-chain/src/chainstate.rs`). In a block
  below the height, a version 0x03 or 0x04 output is anyone-can-spend with any witness. In a block at or above
  it, only a spend that meets [LOCK-6] or [LOCK-7] is valid.
- Creating a version 0x03 or 0x04 output is valid at every height, with a program of any length up to 80 bytes
  ([LOCK-6], [LOCK-7]: [LOCK-4] does not apply). From the height, such an output with a 32-byte program can be
  spent only by its key(s); one with any other program length can never be spent.
- Outputs created **before** the height fall under the rules at the height like any other: from then on, the
  key whose hash is the program is needed, and a program that is not 32 bytes freezes the coin.
- The mempool judges a transaction by the rules of the next block ([POL-2], [POL-4];
  `crates/ltr-mempool/src/lib.rs`, `accept`). A node whose tip is at `H − 1` accepts savings transactions; a
  reorganisation to a lower tip offers every mempool transaction again under the new tip's rules ([POL-9],
  `resubmit_after_reorg`), so savings transactions below the boundary drop out.
- The signature-cache key ([POL-10]) has a bit for [LOCK-6] and [LOCK-7], so an entry made under one rule set
  never answers under the other.

Policy, addresses and wallet (non-consensus, already gated on activation in the code):
- **[POL-2]** P2SLH and hybrid outputs and inputs with a 32-byte program become standard where active for the
  next block. **[POL-3]** dust limits: 6,000 units (P2SLH) and 10,000 units (hybrid).
- **[ADDR-1]** `lt1r…` (P2SLH) and `lt1y…` (hybrid) on main, `tlt1r…` and `tlt1y…` on the testnet, accepted only
  where `slh_dsa_activation` is set and reached by the next block; wallets wait `G` blocks more ([WAL-12]).
  Decoders without chain state accept them only when their caller says savings are active, which the caller reads
  from its node (`getblockchaininfo`, `savings.address_versions`).
- **[WAL-12]** savings keys at purpose 205' (and 204' for the ML-DSA half of a hybrid lock); **[WAL-4]** the PSLT
  records for savings inputs.

SPEC text that changes with an approved height (wording only, no new rule): the §6.1 table row; the sentence in
[LOCK-5] that says no activation height is set on main and devnet; "regtest only" in [POL-2], [LOCK-6]'s
remarks and [WAL-12] ("regtest today"); and [POL-2]'s note that verification must be measured again before
activation on main, once it has been.

## Rationale
- **Activate at all:** a savings coin that needs both ML-DSA and SLH-DSA to fail before it can be stolen is the
  only defence that does not depend on the rescue rule's freeze. P2SLH alone rests on SHA-256 only.
- **By height, not by miner vote:** docs/LIP.md says soft forks activate by height once node software is
  released and adopted, and that miners do not decide. The code supports exactly this and nothing else.
- **Both versions at one height:** the code has one parameter for both (`slh_dsa_activation`). Activating
  hybrid alone would need a second parameter, a SPEC change and new tests. ADR 0020 leaves open whether P2SLH
  gets an address at all ("Not decided" 3); that is a wallet question and does not need a second consensus
  height.
- **The existing testnet chain, not a new one:** the policy tree was activated at genesis on a new testnet
  chain. For savings, activating on the running chain at `H_test` exercises the same path main will take:
  blocks on both sides of the height, a reorganisation near it, and old and new nodes side by side.
- **SLH-DSA-SHA2-128s, not 192s or 128f:** decided in ADR 0016 (category 1 is enough when the point is a
  second, different assumption; 192s doubles the signature to 16,224 bytes, 128f makes it 17,088 bytes).
- **Alternatives:** keep the versions reserved (savings then rest on ML-DSA and the rescue draft alone); a hard
  fork (never needed: [LOCK-5] was reserved for this); a new output version for savings (pointless: 0x03 and
  0x04 have fixed meanings, and [LOCK-5] forbids giving them others).

## Activation mechanism: what the code supports today
- **A compiled-in height.** `slh_dsa_activation: Option<u32>` in `crates/ltr-consensus/src/params.rs`, `None`
  on main and devnet and `Some(0)` on regtest. There is no command-line or configuration override: a node
  release changes it. A unit test (`slh_dsa_is_active_on_regtest_only`) pins today's values and also checks a
  later height (`Some(500)`) flips the rules at exactly that height.
- **Height-aware everywhere consensus needs it.** Block connection, the mempool (next block), the signature
  cache, the explorer (`bins/ltr-explorer/src/index.rs`) and the swap engine pass the height. ADR 0016's note
  that the rules were found from the genesis hash only, "sound only for an activation at genesis or never", is
  out of date for these paths. The wallet sizes and signs by the rules of the next block too
  (`Wallet::signing_rules`), and the node and the explorer name locks by them.
- **No signalling.** No consensus rule reads the block header's version since [BLK-1] was withdrawn; every
  template carries `BLOCK_VERSION = 1` (`crates/ltr-node/src/mining.rs`). There are no version bits and no
  coinbase marker, so miner readiness cannot be read from the chain today.
- **A wait in the wallet.** `savings_wait` in the same parameters, not consensus: the wallet hands out and pays
  savings outputs only from `G` blocks after the height (1,440 on main, 2,880 on the testnet, 0 on regtest).
- **The activation state over the RPC.** `getblockchaininfo` reports `savings` (docs/RPC.md, "Savings outputs"):
  the height, whether the next block is at or above it, the height wallets offer savings from, and the address
  versions to accept now. The wallet service reports the two heights in `getsavingsinfo`.
- **What old nodes do** (any release with `slh_dsa_activation = None`): versions 0x03 and 0x04 are reserved
  ([LOCK-5]). They accept every block that creates or spends such outputs, whether or not the spend meets
  [LOCK-6] or [LOCK-7]. They do not relay or mine transactions that create or spend them ([POL-2]: "output
  version 3 is not standard"). A peer that relays one is not penalised: a policy refusal only records the
  transaction as rejected (`crates/ltr-p2p/src/handler/relay.rs`). Their mempools never hold savings
  transactions, so a compact block that carries one needs a `getblocktxn` round trip to reach them.
- **What old wallets do:** every decoder released so far refuses `lt1r…` and `lt1y…` (ADR 0020, table "What
  software released today does with a savings address"), so an old wallet cannot pay a savings output. Old
  wallets never derive savings keys and do not see savings coins as theirs.

- **An old node after a block that breaks the new rules.** It accepts such a block and passes it on. An upgraded
  node that receives it from the old one refuses it, disconnects the old node and refuses its address for a day
  ([P2P-10]). The old node follows the upgraded chain once that has more work, through any peer that has not
  refused it. Tested over real connections in `crates/ltr-p2p/tests/savings_activation.rs`.
- **A node upgraded after the height** judges the blocks from the height on again when it first starts, before it
  serves anyone, and leaves a block that breaks the new rules, with those on it, for its parent ([CHAIN-8]). At
  the worst case measured (38.2 ms for a full block, docs/BENCHMARKS.md) that is 55 s for each day it was late.
  Payments confirmed only on the chain it leaves are unconfirmed again. Such a payment names the tip it was made
  at as its lock time ([TX-8]), so no node takes it back before the new chain is as high: until then the
  desktop and Android wallets show their own as pending, and then offer them to the node again (docs/WALLET.md,
  "Chain following"). The wallet in the browser shows them as dropped. A pruned node that no longer has all
  those blocks does not start and says that it must sync again from peers: with `--prune` that can be the case
  from two days after the height.
- **What a deep rollback costs.** The node reads the blocks it leaves one at a time. Their coin changes stay in
  memory until they are written together with the new tip, in one write, so that a crash leaves the old chain or
  the new one, never half of one: about 200 bytes for each coin the blocks created or spent, some 120 MB for each
  day of full blocks (1,440 blocks of 137 inputs and 274 outputs; worked out from the size of an entry, not
  measured). The transactions of up to 100 left blocks are offered to the mempool again, one block at a time; those
  of a deeper rollback are not, and the log says so ([POL-9]). Whoever made one can send it again, as the wallet
  does by itself for its own.
- **An explorer behind such a node** undoes at most 100 blocks by itself (`--max-reorg`) and then stops at the old
  tip, with the reason on every page: rebuild its index after a late upgrade (docs/EXPLORER.md).

## Deployment plan (proposed)
Every number in this section is a proposal.
1. **Close the gaps** listed under "Not yet built or tested" that block a main activation (1 to 5, 11 to 15; open
   today: 13 and 14), on regtest and in tests, before any height is set.
2. **Testnet release.** A node release that sets `H_test`, at least two weeks after the release (40,320 blocks
   at 30 s). The release notes name the height and what changes for miners and wallets.
3. **Testnet observation, at least four weeks after `H_test`** (80,640 blocks). Observe and record:
   - blocks on both sides of `H_test` connected by every public testnet node, with no invalid-block log;
   - savings payments, `migrate` runs, savings spends and fee bumps from the desktop wallet and the Android
     app, with signing and key-generation times on real phones;
   - a deliberate reorganisation across `H_test` on a private copy of the chain (test harness or a separate
     regtest-like set-up with a later height), with the mempool and wallets behaving as specified;
   - an empty-witness spend of a 0x03 output refused from `H_test` and the sender's node not banned by old
     peers;
   - an old-release node on the same network following the chain throughout;
   - verification time per block on the slowest node the project runs, including one without SHA extensions.
4. **Main release** only after a clean observation period. It sets `H_main` at least eight weeks after its
   publication (80,640 blocks at 60 s), so that node operators, pools, exchanges and wallet users can upgrade.
   Before choosing `H_main`, read the explorer's `/api/outputs` (versions 3 and 4, created and unspent) to see
   whether any reserved 0x03 or 0x04 outputs already exist on main, since the height freezes or locks them.
5. **Before `H_main`:**
   - **Miners and pools** run the release on the node that builds their templates (`ltr-pool` and every
     template source), and do not mine transactions handed to them outside their node's mempool.
   - **Exchanges and integrators** upgrade their nodes, so that their view of confirmed coins is the
     upgraded nodes' view, and do so before the height: a node upgraded later corrects its chain by itself, but
     until then it may have shown payments that this chain loses (see "A node upgraded after the height" above).
     Nothing else changes for them; to pay savings addresses they follow
     `docs/EXCHANGES.md` (versions 3 and 4 only where active, per-kind dust limits).
   - **Wallet users** need do nothing; savings stay hidden until the wallet's node is past the height.
   - **Adoption** is measured outside consensus: the share of reachable nodes on the release (peer user
     agents), and written confirmation from the pools that produce most blocks. Without such confirmation the
     height is moved by a new release before it is reached.
6. **At and after `H_main`:** watch that public nodes agree on the tip, that no block is refused, and that the
   first savings spends confirm. Wallets offer savings only from `H_main + G` (`savings_wait`: 1,440 blocks
   on main, about a day; 2,880 on the testnet), so that a savings output can be stolen only by a
   reorganisation more than `G` blocks deep that moves its creation and a spend below the height.

**Undoing.** Before the height, a release can set the parameter back to `None`; every node that enforces it
must take that release before the height, or the network splits there if a block breaks the rules. After the
height there is no clean undo: dropping the rule would make every savings coin anyone-can-spend to the nodes
that drop it, and enforcing nodes would refuse their blocks.

**Postponing.** A release that moves the height up is a plain release only while no node has reached the old
height. A node that has, and refused a block for the rules, keeps the block marked as invalid under the later
release too: a start judges again what was accepted ([CHAIN-8]), never what was refused. It stays off the chain the
others follow until its operator runs `reconsiderblock <hash>` for that block. So postponing at or after the
height needs an instruction to operators, with the hash of each refused block, not a release alone. The same holds
for a release that sets the parameter back to `None`.

## Risks
- **Old nodes and miners.** After the height, a block that spends a savings output without valid signatures is
  valid to old nodes and invalid to upgraded ones. If miners who produce most blocks have not upgraded, such a
  block can become the longest chain old nodes follow, while upgraded nodes stay on their own; anyone relying on
  an old node would then see a theft confirmed. Old miners do not pick such a transaction from their own
  mempools ([POL-2]); it would have to be handed to them or crafted by them. This is why adoption by the pools
  that produce most blocks is a precondition.
- **Anyone-can-spend before activation.** Until the height, any 0x03 or 0x04 output on main can be taken by
  whoever mines a block that spends it. Lataris software never creates one: wallets refuse savings addresses
  and nodes refuse to relay such outputs. Software outside the repository that decodes addresses with a generic
  Bech32m library could build one, and a miner could include it (ADR 0020). At the height, such outputs become
  locked to their program, or frozen if the program is not 32 bytes.
- **Reorganisation across the height.** A savings output created just after the height can be taken by a
  reorganisation that moves its creation and an empty-witness spend below the height. The wallet's wait `G`
  makes that reorganisation at least `G` blocks deep. Other software that makes savings outputs has to wait by
  itself; the node reports the height to wait for (`savings.offered_from`) and does not enforce it.
- **Wallet behaviour before and after.** Before: savings methods are refused with the reason, no savings
  address is handed out or paid, and no savings key is derived. As soon as a release with a height is
  installed, the wallet derives savings keys (at least 20: 5 per kind and chain) at every unlock, even before the
  height. From the height the wallet can spend a savings coin it holds; from `G` blocks later it offers savings:
  the desktop wallet and the Android app (both run `ltr-walletd`) offer savings, the Android
  app untested on a device; the browser wallet, external signers and watch-only wallets have none. A restore finds savings coins only within
  5 unused keys per kind and chain ([WAL-12]).
- **Block weight and fees.** A signed P2SLH input weighs 8,053 WU and a hybrid input 13,320 WU, against 5,428
  WU for P2PQH: at any fee rate, about 1.5× (P2SLH, 2,014 vB) and 2.5× (hybrid, 3,330 vB) the fee of a P2PQH
  input (1,357 vB). A main block of 800,000 WU holds about 94 one-input P2SLH transactions, 58 hybrid or 137
  P2PQH. A migration costs mostly the P2PQH inputs it spends (its hybrid output is as small as a P2PQH one), so
  a wave of migrations after the height can fill blocks and raise fees for everyone for a while; `migrate`'s
  batches and spacing spread it.
- **Verification time.** On the reference machine (Ryzen 5 5600H, one thread, docs/BENCHMARKS.md) a full block
  of P2SLH inputs connects in 20.8 ms and one of hybrid inputs in 27.3 ms, against 38.2 ms for P2PQH. With
  software SHA-256 (a stand-in for a CPU without SHA extensions) P2SLH is the worst case at 53.1 ms, 1.33× a
  P2PQH block. A real CPU without SHA extensions has not been measured.
- **Signing and key generation on phones.** One SLH-DSA signature takes about 155 ms on the reference machine
  (ADR 0016). Neither signing nor savings key generation has been measured on a phone or a low-end desktop; a
  migration that signs many inputs and an unlock that derives every savings key are the slow cases.
- **A new implementation in consensus.** The SLH-DSA backend is RustCrypto `slh-dsa` 0.2.0, released on
  2026-12-03. It is checked against the NIST ACVP vectors, against `fips205` 0.5.0 in a property test, and by a
  plain-Python verifier, which test its results, not its code. A disagreement between implementations after the
  height splits the chain; a bug that accepts a bad signature lets savings coins be stolen
  (docs/KNOWN_ISSUES.md rates this "high (where active)").

## Not yet built or tested for a main activation
The numbers stay as they were when the list was written, since other parts of this draft use them.

Closed, each with its tests:

- **1. The PSLT code follows the height.** The wallet sizes and signs savings inputs by the witness rules of the
  next block (`Pslt::signed_weight_with`, `Wallet::signing_rules`), no longer by those of genesis. A signer that
  follows no chain knows no height and goes by the strictest rules its release schedules: a signature made under
  them is valid at any height. It names outputs by the rules at genesis, so that one below the height, which
  anyone can spend, never reads as a savings lock to it. The check before signing counts an output to the wallet's
  own savings key as leaving the wallet below the height, and in a signer that knows no height, with a notice that
  says why. `crates/ltr-wallet/src/wallet/savings_height.rs`
  (`a_savings_coin_is_sized_signed_and_spent_after_a_later_activation`,
  `an_output_to_an_own_savings_key_is_the_wallets_only_from_the_height_on`,
  `a_wallet_that_follows_no_chain_signs_under_the_rules_its_release_schedules`),
  `crates/ltr-wallet/src/pslt.rs` (`savings_inputs_records_sizes_and_signatures`).
- **2. Lock names follow the height.** `lock_json` and `tx_json` take the rules of the next block, in the node,
  the wallet service and the explorer: below the height 0x03 and 0x04 are `reserved`.
  `crates/ltr-json/src/json.rs` (`versions_3_and_4_are_named_only_where_they_are_active`),
  `crates/ltr-rpc/src/tests.rs` (`savings_locks_are_named_by_the_rules_of_the_next_block`).
- **3. The wallet service without a loaded wallet** asks its node for the height, only where one is set.
  `crates/ltr-wallet-api/src/methods/savings_height.rs`
  (`without_a_wallet_savings_addresses_are_accepted_from_the_nodes_height`).
- **4. The node reports the activation state** in `getblockchaininfo` (docs/RPC.md, "Savings outputs"); a caller of
  the SDKs passes `savings.address_versions` as the active versions. `crates/ltr-rpc/src/tests.rs`
  (`the_node_reports_whether_savings_outputs_are_active`).
- **5. The wait `G`** is `Params::savings_wait`, not consensus. `crates/ltr-consensus/src/params.rs`
  (`savings_are_offered_only_after_a_wait_past_their_activation`),
  `crates/ltr-wallet/src/wallet/savings_height.rs`
  (`savings_are_offered_only_after_the_wait_and_can_be_spent_during_it`).
- **11. Height-activation tests for savings.** `crates/ltr-chain/tests/savings_activation.rs`: the block before, at
  and after the height, a program of the wrong length, a reorganisation across the height, the signature cache, a
  restart next to it, a node upgraded after it. `crates/ltr-node/src/tests/savings_height.rs`: the mempool at the
  border, through a reorganisation and a restart. `crates/ltr-wallet/src/wallet/savings_height.rs`: the wallet's
  gate and signing in both directions.
- **12. Vectors outside regtest.** `testdata/consensus/savings_heights.json`: spends of both versions on the main,
  devnet and regtest genesis, below, at and above a height that is a test's number only, and without one.
  Written by `crates/ltr-chain/examples/savings_height_vectors.rs`, replayed by
  `crates/ltr-chain/tests/savings_height_vectors.rs`, decided again by `scripts/vectors/rules_check.py`.
- **15. Old and new nodes together.** `crates/ltr-p2p/tests/savings_activation.rs`, over real connections: relay by
  each node's own rules, a block with a savings spend reaching an old node with only the missing transaction
  sent, no scores or bans, an old node's block taken by the new ones, a spend without signatures, and an old node
  upgraded after that. The old node is today's code with no height, as every release on main and the testnet: a
  released program cannot be given one, and on regtest it activates at genesis.
- **17. A node upgraded after the height** finds by itself a block it already has that breaks the new rules
  ([CHAIN-8]). `crates/ltr-chain/tests/savings_activation.rs`
  (`a_node_upgraded_after_the_height_judges_the_blocks_from_it_on_again`),
  `crates/ltr-chain/src/chainstate/judge_tests.rs`: each block judged once, a failure of every storage call on the
  way, a release from before the height in between, a moved height, a pruned node, a UTXO snapshot (also with a
  restart before its rejection), damaged undo data, a malformed record, and nothing read or written on a network
  without a height. `crates/ltr-wallet/src/wallet/savings_height/late.rs`: a node with both indexes, its saved
  mempool and a wallet, upgraded after a theft that was paid on twice, ends with the UTXO set, indexes and filters
  of a node upgraded in time, and the wallet with the coins of one restored there.

These tests run on private networks (`ltr_consensus::testkit::private_network`): another network's genesis with a
height of the test's own. The function is behind the `testkit` feature, which only dev-dependencies turn on, so no
program can be built or configured with such a height.

Open, code:

- **6. Texts that say regtest only:** `SAVINGS_NOTICE` ("Not for real funds") and `savings_inactive_reason`
  ("Savings accounts work on regtest only") in `crates/ltr-wallet/src/wallet/migrate.rs`, the web wallet's
  strings, docs/WALLET.md, docs/CRYPTOGRAPHY.md, docs/EXCHANGES.md, docs/SIGNER.md, docs/KNOWN_ISSUES.md and
  the SPEC sentences listed above.
- **7. Who pays savings addresses:** payment links and invoices, the node RPC, the explorer search, the faucet,
  the miner and the pool refuse them on every network (ADR 0020, "Not decided" 6).
- **8. Missing wallets:** the browser wallet has no savings; external signers do not implement SLH-DSA keys
  (docs/SIGNER.md); watch-only wallets cannot make savings locks without a key bundle that carries the SLH
  seeds (ADR 0020, "Not decided" 8).
- **9. No readiness marker** for miners and no tool that measures adoption.
- **10. Restore gap** of 5 unused savings keys unchanged (ADR 0020, "Not decided" 5).

Open, measurements:

- **13. Verification on a CPU without SHA extensions** (ADR 0016, [POL-2], docs/BENCHMARKS.md "Not measured").
- **14. Signing and key-generation time on phones** and low-end desktops; the Android app's Savings page on a
  real device.
- **16. The `slh-dsa` crate's code** has been checked by its results only, as above; nobody has read it through for
  this project.

## Backwards compatibility
A soft fork: every block valid under [LOCK-6] and [LOCK-7] is valid under [LOCK-5], so old nodes accept the
upgraded chain and follow it while it has the most work. Transactions and blocks that do not touch versions
0x03 and 0x04 are unaffected. Old wallets keep working and refuse savings addresses; old nodes do not relay
savings transactions but are not penalised for that, nor do they penalise peers that send them. Regtest is
unchanged. After the height, an old node can be shown a chain that spends savings coins without signatures;
running the release is the only protection.

## Test vectors
What exists today (regtest with the activation at genesis, but for the last entry):
- `testdata/acvp/slh-dsa-sha2-128s.json`: NIST ACVP (10 keyGen, 28 sigGen, 28 sigVer), checked by the Rust
  crate's tests and by `scripts/vectors/slhdsa_ref.py` (plain Python from FIPS 205).
- `testdata/consensus/rules.json`, scenario `main`, steps 161 to 175: creation of P2SLH, hybrid and a 31-byte
  version 3 output; invalid spends for every [LOCK-6] and [LOCK-7] shape, a bad SLH-DSA signature ([SIG-5]),
  a bad ML-DSA signature in a hybrid witness ([SIG-2]), swapped signatures, a missing half; a valid spend of
  both kinds in one transaction. Generated by `crates/ltr-chain/examples/rule_vectors.rs`, replayed by
  `crates/ltr-chain/tests/rule_vectors.rs`, decided again by `scripts/vectors/rules_check.py`.
- `testdata/wallet/slh_derivation.json` (6 cases, [WAL-12]), written and checked by
  `scripts/vectors/slh_wallet_ref.py` without Rust code.
- `packages/sdk/vectors/wal8.json`, `address_vectors`: 4 valid savings addresses (main, devnet and regtest,
  with the caller's `active_versions`) and 6 refused (3 inactive, including only the other version active; 2
  wrong program lengths; version 5 with savings active).
- Unit and integration tests: `crates/ltr-consensus/src/slh_validation_tests.rs` (including a forged spend
  valid on main, where 0x03 is reserved), the mempool policy tests (`crates/ltr-mempool/src/policy.rs`),
  `crates/ltr-wallet/tests/savings.rs`, `crates/ltr-wallet/tests/light_hooks.rs`, the explorer tests.
- Fuzzing: `fuzz/fuzz_targets/slh_witness.rs` and `address.rs`.

- `testdata/consensus/savings_heights.json` and the height tests of gaps 11, 12 and 15: see the list above.

## Security considerations
- **Theft before activation and across it:** see "Risks". The defences are policy (no relay, no wallet
  creates the outputs) before the height, and the wait `G` and broad miner adoption around it.
- **Denial of service:** verification is bounded by the weight limits; per weight unit a P2SLH input costs less
  than a P2PQH input with SHA extensions and about 1.4× without (ADR 0016). No per-block limit on SLH-DSA
  verifications is proposed. An invalid SLH-DSA spend costs the sender's peer score ([LOCK-6] failure is a
  consensus failure) once the node enforces the rule.
- **Hybrid strength:** a hybrid coin falls only if both ML-DSA-65 and SLH-DSA-SHA2-128s fail. A P2SLH coin rests
  on SLH-DSA alone; the wallet recommends hybrid and `migrate` moves P2SLH coins to hybrid locks.
- **Rescue:** the rescue draft covers versions 1 and 2 only. The ML-DSA half of a hybrid key comes from a
  [WAL-2] path (`m/204'/coin'/2'/…`), so its ξ exists if a rescue rule is ever extended to it.
- **Implementation risk:** see "A new implementation in consensus" above.

## Reference implementation
The rules, policy, addresses and wallet are implemented and active on regtest: `crates/ltr-crypto/src/slhdsa.rs`,
`crates/ltr-consensus/src/validation.rs` and `params.rs`, `crates/ltr-chain/src/chainstate.rs`,
`crates/ltr-mempool/src/policy.rs`, `crates/ltr-primitives/src/address.rs`, `crates/ltr-wallet/src/savings.rs`,
`crates/ltr-wallet/src/wallet/migrate.rs`, `crates/ltr-wallet/src/pslt.rs`. Activation on main or the testnet
is a change of `slh_dsa_activation` in `params.rs` once the gaps above that block it are closed; no branch does
that yet.

## Open questions
1. `H_test` and `H_main` (the owner's decision), and the notice periods proposed above (two weeks for the
   testnet, eight for main, four weeks of testnet observation).
2. The length of the wallet's wait `G` after the height (built: about a day), and whether the node's relay policy
   should wait too. Today only the wallet does.
3. How miner readiness is shown: written confirmation from pools, peer user agents, or an informational
   header-version bit (no consensus rule reads the version, so setting a bit is valid, but nothing sets or
   reads one today).
4. Whether P2SLH (0x03) gets an address on main, or only hybrid (ADR 0020, "Not decided" 3).
5. The restore gap, and who may pay savings addresses (ADR 0020, "Not decided" 5 and 6).
6. Whether savings wait for a review of the `slh-dsa` crate's code, or for a later release of it.
7. Whether any reserved 0x03 or 0x04 outputs exist on main today; if so, what holders are told before the
   height.

## Deployment
Activation by height (`slh_dsa_activation`, SPEC §6.1) on the public testnet first and then on main, each in a
node release published well before its height; the heights are not decided. Proposed: the testnet at least two
weeks after its release, observed for at least four weeks; main at least eight weeks after its release, once
the pools that produce most blocks confirm they run it; wallets offer savings only a day after the height.
Nothing here is a rule of Lataris until the owner approves the heights.
