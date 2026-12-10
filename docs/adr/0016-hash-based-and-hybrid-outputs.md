# ADR 0016: Reserved meanings for SLH-DSA and hybrid outputs (versions 0x03 and 0x04)
Status: **proposed** (2026-12-06); **implemented, active on regtest only** (2026-12-06, see
"Implementation" below). This ADR **reserves** the meaning of two output
versions so that no later proposal can give them another one. On main and devnet it activates nothing:
until activation is decided (at genesis or by a LIP), versions 0x03 and 0x04 stay what [LOCK-5] says (valid,
anyone-can-spend by consensus, non-standard, never created by wallets). Regtest gives them the meanings below
from genesis, so they can be tested end to end.

**Problem.** Every Lataris coin rests on one assumption: that ML-DSA (Module-LWE and Module-SIS) holds and
that its implementation is right. ADR 0015 prepares a rescue if it fails; it is better that savings never
depend on one assumption in the first place. Hash-based signatures (FIPS 205, SLH-DSA) rest only on the hash
function, the same assumption as proof of work and addresses. Their cost is size: a SLH-DSA-SHA2-128s
signature is 7,856 bytes and signing takes on the order of a second.

**Decision (proposed).**
- **Version 0x03, P2SLH:** program `TaggedHash("LTR/p2slh", pk)` (32 bytes), `pk` a SLH-DSA-SHA2-128s public
  key (32 bytes, FIPS 205 Table 2). Witness `[pk, sig]`: `pk` 32 bytes and `sig` 7,856 bytes, and
  `SLH-DSA.Verify(pk, sighash(i), sig, ctx = "LATARIS/tx/v1")` (pure mode, as for ML-DSA in [SIG-2]) must
  succeed.
- **Version 0x04, hybrid (P2HYB):** program `TaggedHash("LTR/p2hyb", pk_ml ‖ pk_slh)`. Witness
  `[pk_ml, pk_slh, sig_ml, sig_slh]` (1,952 + 32 + 3,309 + 7,856 bytes). **Both** signatures must verify over
  the same sighash and context. A hybrid coin is safe while either scheme holds.
- **Key derivation:** both keys from the same BIP39 seed by [WAL-2], in new accounts: `ξ` for ML-DSA as
  today, and the three 16-byte SLH-DSA seeds (`SK.seed`, `SK.prf`, `PK.seed`) from a hardened path with
  purpose `205'`. So the 24 words still restore everything, and ADR 0015's rescue argument extends to the
  ML-DSA half.
- **Sighash:** unchanged ([SIG-1]); it already commits to each input's lock version and program.
- **Weight:** a P2SLH input is about 7.9 kWU and a hybrid one about 13.2 kWU (one-to-one witness weight),
  against 5.3 kWU for P2PQH: fine for long-term savings that move rarely, too heavy for daily payments.
  Wallets offer them as "savings" outputs, not as the default.
- **Parameter set: SLH-DSA-SHA2-128s (decided 2026-12-06).** SLH-DSA-SHA2-128s is NIST category 1 (as hard to break
  as AES-128 key search; NIST judges that adequate against quantum attackers because Grover's search
  parallelises poorly). SLH-DSA-SHA2-192s is category 3, like ML-DSA-65, at 48-byte keys and 16,224-byte
  signatures (about 16.3 kWU per input, 22 kWU hybrid). What makes a hybrid coin survive a lattice break
  is the different assumption, not equal categories, so 128s is proposed; 192s is the conservative choice
  if the extra 8 KB per savings spend is acceptable. Decide with a benchmark of verification time per block
  at the worst case.
- **Version 0x05** stays reserved for a policy tree (timelocked recovery paths, vaults), to be specified
  separately and only if needed (ADR 0019).

**When (decided 2026-12-06: the recommendation below).** Path 1 if an independent review of the SLH-DSA
implementation and the hybrid rules is done before mainnet; path 2 otherwise. Until then the versions stay
inactive on main and devnet. The two paths:
1. **At genesis**, if an independent review of the SLH-DSA implementation and of the hybrid rules is done
   before mainnet. Cleanest: no soft fork, and savings outputs exist from day one.
2. **Later, by soft fork** (by height, [LOCK-5] makes that possible): the meanings fixed here make the LIP
   short.

**Not chosen.** XMSS/LMS (stateful: reusing a one-time key by restoring an old backup loses the coins);
SLH-DSA-128f (faster signing, 17,088-byte signatures); a hybrid "either" lock (as weak as the weaker scheme).

**Consequences.** The SPEC's version table names 0x03 and 0x04 with these meanings, marked "reserved, not
active". Implementation (a FIPS 205 crate with ACVP vectors, an independent Python verifier like
`mldsa_ref.py`, wallet accounts, PSLT records) follows separately.

## Implementation (2026-12-06): regtest only

What exists, and where. The SPEC rules are [LOCK-5] (amended), [LOCK-6] (P2SLH), [LOCK-7] (hybrid) and
[SIG-5] (SLH-DSA-SHA2-128s, pure mode, context `"LATARIS/tx/v1"`), with the new tags `LTR/p2slh` and
`LTR/p2hyb` in [HASH-2].
- **Activation is a network parameter**, `slh_dsa_activation` (§6.1): `None` on main and devnet, `Some(0)` on
  regtest. Main and devnet behave exactly as before (a test spends versions 0x03 and 0x04 there with no
  witness and with an arbitrary one). The choice between genesis and a later soft fork is still open; this
  implementation makes neither. Today the rules are found from the genesis hash (`WitnessRules::for_genesis`), which is what the
  signature cache's key already commits to ([POL-10]); that is sound only for an activation at genesis or
  never, and a test refuses any other value. A later activation height needs the height passed through block
  connection (`ltr-chain`) and into the signature-cache key first.
- **Parameter set: SLH-DSA-SHA2-128s**, as proposed and decided (public key 32
  bytes, signature 7,856 bytes). Moving to 192s would change the sizes and the backend type in one module
  (`ltr-crypto/src/slhdsa.rs`), the SPEC sizes, the Python parameters and the vectors.
- **Backend:** the `RustCrypto` `slh-dsa` crate, version 0.2.0. **It is new and unaudited:** 0.2.0 was released
  on 2026-12-03, three days before this implementation (after release candidates 0.2.0-rc.0 to rc.5 during 2026; 0.1.0
  used older `digest`, `sha2` and `signature` versions than the rest of this workspace), and its README says it
  has **never been independently audited**. Nobody has reviewed it for Lataris either: the checks below test
  its results, not its code. Pure Rust, no `unsafe` in its sources; parsing a key or signature
  checks only the length, as FIPS 205 allows. It needs its default features (0.2.0 does not build with
  `alloc` alone). Checked here against the NIST ACVP vectors for SHA2-128s
  (`testdata/acvp/slh-dsa-sha2-128s.json`: 10 keyGen, 28 sigGen, 28 sigVer cases of the pure and internal
  interfaces, from usnistgov/ACVP-Server commit `c719d09b`, with the sha256 of each upstream file) and, in a
  property test, against a second implementation (the `fips205` crate, a test-only dependency).
- **Independent verifier:** `scripts/vectors/slhdsa_ref.py`, plain Python written from FIPS 205 (verification
  and key generation; about 5 s for all 66 ACVP cases). `rules_check.py` uses it for the P2SLH and hybrid
  vectors of `rules.json` (15 steps: a valid creation, valid spends of both kinds in one transaction, and
  invalid spends for every [LOCK-6] and [LOCK-7] shape check, a bad SLH-DSA signature and a bad ML-DSA
  signature in a hybrid witness). The reserved-version vectors moved from version 3 to version 5.
- **Key generation:** `SlhSecretKey::from_seeds(SK.seed, SK.prf, PK.seed)` (FIPS 205 `slh_keygen_internal`)
  and `SlhSecretKey::from_node(k ‖ c)`, for the leaf of a [WAL-2]-style path with purpose `205'`:
  `SK.seed = k[0..16]`, `SK.prf = k[16..32]`, `PK.seed = c[0..16]`. Both secret seeds come from `k`; `PK.seed`
  is public in any case. The wallet accounts that would derive these paths are not built (below).
- **Signing** is hedged by default (fresh 16-byte `opt_rand`); deterministic signing (`opt_rand = PK.seed`) is
  used for test vectors.
- **Policy:** P2SLH and hybrid outputs and spends with a 32-byte program are standard where active (regtest)
  and nowhere else ([POL-2]). Dust limits ([POL-3]) follow the size of each kind's spend, about 3× its cost
  at the minimum relay fee rate of 1 unit/vB: 5,000 units for P2PQH (1,357 vB), 6,000 for P2SLH (2,014 vB) and
  10,000 for hybrid (3,330 vB). (A first version kept 5,000 for every kind: about 2.5× for P2SLH and 1.5× for
  hybrid, so 5,000-unit hybrid outputs were standard yet cost more to spend than they hold from 2 units/vB.)

**Measured** (one machine: AMD Ryzen 5 5600H, release build, one thread, `slh-dsa` 0.2.0 and `ml-dsa` 0.1.2,
a 32-byte message with the transaction context; averages of 400 and 4,000 runs):

| | per signature | input weight | verification per 1,000 WU |
|---|---|---|---|
| SLH-DSA-SHA2-128s verify (P2SLH) | about 161 µs | 8,053 WU | about 20 µs |
| hybrid (ML-DSA-65 + SLH-DSA verify) | about 279 µs | 13,320 WU | about 21 µs |
| ML-DSA-65 verify (P2PQH) | about 118 µs | 5,428 WU | about 22 µs |
| SLH-DSA-SHA2-128s sign | about 155 ms | | |

Input weights are 160 WU of base data plus the witness (counts and lengths included). So per weight unit a
P2SLH or hybrid input costs no more verification time than a P2PQH one on that machine, and the weight limits
bound it: a main block of 800,000 WU full of any one kind needs about 16–17 ms of verification there
(99 P2SLH, 60 hybrid or 147 P2PQH inputs), a 16,000,000-WU regtest block about 0.33 s. Signing at about 0.16 s
is far below "on the order of a second" above.

**Without SHA-256 instructions** (measured 2026-12-06, same machine, Ryzen 5 5600H, which has them). All of
SLH-DSA-SHA2-128s is SHA-256, and `sha2` 0.11 uses the CPU's SHA extensions when it finds them at run time;
ML-DSA-65 hashes with SHAKE, which has no such instructions on x86-64. So the parity above depends on the CPU.
`crates/ltr-crypto/examples/verify_bench.rs` times the consensus verification functions (key decoding
included) one thread at a time; built normally, and again with `RUSTFLAGS='--cfg sha2_backend="soft"'` in its own
target directory, which forces software SHA-256 (the code a CPU without SHA extensions runs; the machine was
not idle; averages of 2,000 runs, two runs each):

| | SHA extensions: per verify | per 1,000 WU | software SHA-256: per verify | per 1,000 WU | 800,000-WU block, software SHA-256 |
|---|---|---|---|---|---|
| P2PQH (ML-DSA-65) | about 229 µs | about 42 µs | about 231 µs | about 42 µs | about 34 ms (147 inputs) |
| P2SLH | about 150 µs | about 18 µs | about 472 µs | about 58 µs | about 47 ms (99 inputs) |
| hybrid | about 377 µs | about 28 µs | about 695 µs | about 51 µs | about 42 ms (60 inputs) |

The ML-DSA figure here is about twice the table above because the consensus function decodes the 1,952-byte
public key (expanding its matrix) on every call, which the earlier measurement did not include. With software
SHA-256, P2SLH costs about 1.4× a P2PQH input per weight unit, and a block full of P2SLH inputs about 1.4× the
verification time of one full of P2PQH inputs: on that machine about 47 ms on main and, scaled by weight, about
0.9 s for a 16,000,000-WU regtest block. That bound comes from the weight limits alone, so **no per-transaction
or per-block cap on SLH-DSA verifications is added.** Not measured: a CPU that really lacks SHA extensions (older
x86-64 servers and VPS hosts; slower in general, for ML-DSA too). Measure there before activation on main.

**Built since:** the wallet's savings account (`docs/WALLET.md`, "Savings"), PSLT records, and
RPC and explorer names for the two kinds, all on regtest only.

**Not done:** addresses for these outputs ([ADDR-1] still gives addresses to versions 0x01 and 0x02 only), an
independent review of the implementation (the `slh-dsa` crate included) and of these rules,
a verification benchmark on a CPU without SHA extensions, and the decision between genesis and a later soft
fork for main.
