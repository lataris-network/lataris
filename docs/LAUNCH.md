# Launch principles

Money can be trusted when nobody owns it: its rules are open, nobody holds coins that were not mined, and it
keeps running without anyone's permission. Lataris writes its principles down before launch, so they are
decided rather than drifted into. Each principle names how anyone can check it.

| Principle | What it means | How to check it |
|---|---|---|
| **Fair launch** | No premine, no founder reward, no token sale, no allocation of any kind. Every coin is mined | The genesis output is a data carrier of value 0 and cannot be spent ([GEN-1]). The coinbase rule allows only `subsidy + fees` ([BLK-11]). Both have test vectors |
| **No launch windfall** | Nobody mines cheap coins while the difficulty is still finding the real hash rate | The first 4,320 blocks (about 3 days) pay no subsidy, and for the first 43,200 blocks (about 30 days) the difficulty half-life is one hour, not two days ([SUBSIDY-1], [DIFF-1], ADR 0013). `scripts/launch_sim.py` measures what a large miner gains: about 0.03–0.06 % of the supply, against 1–3 % without these rules |
| **A dated genesis** | The mainnet genesis message quotes a public headline from launch day | The message is in SPEC §6.1. A headline can't be known in advance, so nobody can have mined the chain in secret before that day |
| **Mining open to ordinary hardware** | Proof of work is RandomX-LTR, designed for general-purpose processors: random programs over a 2 GiB dataset. Fast mining needs about 2 GB of memory; with less, a computer mines in the slower light mode. Rented and borrowed processors can mine too, so confirmations are counted in work (ADR 0014) | [POW-1]–[POW-4], ADR 0022 |
| **If ML-DSA is ever broken, lost-seed coins are frozen** | A rescue rule (dormant, ADR 0015) would let holders prove ownership with a hash preimage from their seed after a one-day wait (1,440 blocks). Coins whose holder cannot do that, because the seed is lost, stay where they are: nobody, attacker included, can move them, and nothing is confiscated or reassigned. Decided now so that it is never decided under pressure | ADR 0015, `docs/lips/draft-rescue.md` |
| **Fixed supply** | 21 million LTR, issued on a schedule known in advance | [SUBSIDY-1] and the supply test, which sums every era exactly (ADR 0011) |
| **Open rules** | The SPEC is normative, and every rule has valid and invalid vectors and an independent Python check | `testdata/consensus/`, `scripts/vectors/` |
| **No admin key** | No alert key, no kill switch, no checkpoints that can be changed remotely, no upgrade the software applies by itself. The desktop app checks a signed version file once a day (it can be switched off) and never installs anything: no key can push text, links or code to it, only a version number | The code has no such paths. The desktop app accepts the version file only with signatures by two release keys, and its notice shows the version with a fixed text and a fixed link to the download page (`apps/desktop/src-tauri/src/update.rs`, docs/DESKTOP.md "Updates"). The audit package (`docs/AUDIT.md`) asks the auditor to confirm it |
| **Rules change only by proposal and adoption** | A change is a numbered Lataris Improvement Proposal (LIP). It activates only when node operators run software that enforces it | `docs/LIP.md` |
| **Reproducible releases** | Anyone can rebuild a release and get the same bytes. Releases are signed by several maintainers, once there are several | `docs/TESTING.md` ("Reproducible builds"), `docs/RELEASE.md` |
| **Audited before value** | No mainnet launch before an independent audit has been done and its findings fixed or published | `docs/AUDIT.md`, `docs/KNOWN_ISSUES.md` |
| **The foundation funds; it does not rule** | A future Lataris Foundation can fund grants, audits and events. It holds no special power in the protocol | No code path treats any key or party specially |

## Before mainnet
1. The independent audit (`docs/AUDIT.md`) is done, and its findings are fixed or published as open issues. It
   includes a third-party review of RandomX version 2's changes from version 1 and of the RandomX integration
   (ADR 0022): no public main network before that review.
2. A public testnet has run without a consensus failure for at least 90 days, under the chaos tests
   (`docs/TESTING.md`, "Chaos devnet").
3. Reproducible builds are verified by a second, independent builder.
4. The genesis headline is chosen on launch day. The genesis blocks are built (not mined: genesis is exempt from
   proof of work, ADR 0022) with `crates/ltr-consensus/examples/mine_genesis.rs` through
   `scripts/genesis_ceremony.sh`, and the hashes are published with the source.
5. Seed nodes are run by at least three independent operators.
