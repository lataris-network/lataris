# ADR 0020: Addresses for savings outputs (versions 0x03 and 0x04)
Status: **accepted** (2026-12-07): option A.
**Decided:** the address form, option A ("Same prefix, as drafted"): versions 0x03 (P2SLH, `lt1r…`) and
0x04 (hybrid, `lt1y…`) in the Bech32m data part, under the same HRPs, accepted only where savings
outputs are active (gated on activation). It follows ADR 0016 (the meanings of versions 0x03 and 0x04)
and amends SPEC [ADDR-1] and [WAL-12]. **Still open:** whether savings outputs are active at launch on
main, and ADR 0016's question of genesis or a later soft fork (until that is decided, savings outputs
are not active on main and devnet); the other questions under "Not decided" except the first.

**Context.**
- [ADDR-1] gives addresses to versions 0x01 (P2PQH) and 0x02 (P2PQMS) only: Bech32m, HRP `lt` / `tlt` /
  `rlt`, data `[version] ‖ convertbits(program)`, program exactly 32 bytes. The code agrees:
  `AddressKind` has two variants and `Address::from_lock` returns `None` for every other lock
  (`crates/ltr-primitives/src/address.rs`).
- P2SLH (0x03) and hybrid (0x04) outputs also have a 32-byte program ([LOCK-6], [LOCK-7]). They are active
  on regtest only: `slh_dsa_activation` is `None` on main and devnet and `Some(0)` on regtest
  (`crates/ltr-consensus/src/params.rs`). Where inactive they are reserved versions: anyone-can-spend by
  consensus and non-standard ([LOCK-5]).
- Today a savings lock has no address. `getsavingslock` and the web wallet's Savings page show it as
  version, program and hex encoding (`docs/WALLET.md`, "Savings"; [WAL-12]). Coins reach it only through
  `migrate`, change of a savings spend, or a transaction built by hand. `createpslt`, `send` and
  `sendmany` take addresses only (`bins/ltr-walletd/src/methods.rs`, `fn address` and `fn outputs`), so
  nobody else's wallet can pay a savings lock.
- The `bech32` crate (0.12.0) that `Address` uses decodes every witness version 0 to 16:
  `segwit::decode` checks `validate_witness_version` (`to_u8() > 16` is the only refusal) and a program of
  2 to 40 bytes (`bech32-0.12.0/src/primitives/segwit.rs`). Lataris refuses the other versions in its own
  code, after decoding: `Address::from_str` returns `AddressError::UnsupportedVersion` for anything but 1
  and 2. Any other implementation built on a generic Bech32m address library inherits the library's
  acceptance of versions 1 to 16 unless it adds the same check.

**What every option has to answer.**
1. What a wallet released before the change does with the new form: refuse it, or build an output that is
   anyone-can-spend where 0x03 and 0x04 are inactive.
2. Length and QR size, compared with today's addresses.
3. Checksum strength over that length.
4. How it fits activation on main: at genesis, or a later soft fork by height (ADR 0016).
5. The error a user sees.

## What software released today does with a savings address

Checked in the code for every decoder in the repository. **Every one refuses both forms below. None
builds a version 0x03 or 0x04 output from an address**, so no wallet in this repository can be made to
pay an anyone-can-spend output this way, on any network.

| Decoder | Version in data, same HRP (`lt1r…`, `lt1y…`) | Separate HRP (`lts1…`) |
|---|---|---|
| Rust `Address::from_str` / `parse_for` (`crates/ltr-primitives/src/address.rs`): node, walletd, CLI, explorer, faucet, miner, pool | `unsupported address version 3` (or `4`) | `unknown address prefix "lts"` |
| walletd `send` / `createpslt` (`bins/ltr-walletd/src/methods.rs`, `fn address`) | RPC error -5, `lt1r…: unsupported address version 3` | -5, `lts1…: unknown address prefix "lts"` |
| node and walletd `validateaddress` (`crates/ltr-rpc/src/methods.rs`, walletd `fn validate_address`) | `valid`/`isvalid: false` with the same text | same |
| web wallet Send page (`apps/wallet-web/src/pages/Send.tsx`, text in `i18n/en.ts`) | "Not a valid address for this network: unsupported address version 3" | "Not a valid address for this network: unknown address prefix "lts"" |
| web wallet payment link `lataris:…` (`apps/wallet-web/src/uri.ts`, `networkOf`) | passes the prefix check, then the Send page refuses as above | "This payment link cannot be used: the address is not a main address." |
| TypeScript SDK `parseAddress` (`packages/sdk/src/address.ts`) | `AddressError` code `version`, `unsupported address version 3` | if the data still carries version 3 or 4: `version` (the version is checked before the prefix); with version 1 or 2 in the data: `prefix`, `unknown address prefix "lts"` |
| Python SDK `parse_address` (`packages/sdk-python/lataris_sdk/address.py`) | same as TypeScript | same as TypeScript (same order of checks) |
| faucet web page (`apps/faucet-web/src/address.ts`, `checkAddress`) | "This kind of address cannot receive coins." | "This is not a main address: those start with lt1." (misleading but safe) |
| explorer search (`bins/ltr-explorer/src/queries.rs`) | "nothing matches: expected a height, block hash, txid or main address" | same |

What could still create an anyone-can-spend 0x03 or 0x04 output on main before activation: **software
outside this repository** that decodes with a generic Bech32m address library (versions 1 to 16
accepted, as above), maps the version straight to the output's version byte, **and** a miner that
includes the transaction directly. Lataris nodes do not relay or accept it: the mempool refuses the output
with `[POL-2] output version 3 is not standard` (`crates/ltr-mempool/src/policy.rs`; `sendrawtransaction` answers RPC error
-26, `crates/ltr-rpc/src/methods.rs`). That risk **exists today for versions 3 to 16**, whatever option is
chosen: under the current `lt` / `tlt` / `rlt` HRPs an `lt1r…` or `lt1y…` string (versions 3 and 4, the
examples under A below) is already valid Bech32m, and so is one with version 5 to 16. A crafted or
wrongly generated string of that form decodes in such code under A, B or C alike, because B keeps the `lt`
HRP for versions 1 and 2. The options differ only in which strings honest Lataris wallets hand out: under A
gated on activation (the recommendation below) they hand out no main `lt1r…` or `lt1y…` before
activation, so before activation A and B carry the same risk.

## Options

### A. The version in the data part, same HRPs
Main P2SLH and hybrid addresses would start `lt1r` and `lt1y` (5-bit values 3 and 4), next to `lt1p`
(P2PQH) and `lt1z` (P2PQMS). [ADDR-1]'s encoding already covers it: only the list of versions with
addresses changes.

Example (program bytes 0 to 31, computed with `scripts/vectors/bech32m_ref.py`'s `encode`, not yet
vectors): `lt1rqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sx2j9y3` (P2SLH, main),
`lt1yqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0sfje79e` (hybrid, main).

- **Older wallets:** refuse (table above), with a correct but unhelpful text ("unsupported address
  version 3"). They never pay an anyone-can-spend output.
- **Length and QR:** the same as today: 62 characters on main, 63 on devnet and regtest. The web wallet's
  QR (`apps/wallet-web/src/qr.tsx`: `lataris:` link, lower case, error correction M, `uqr` 0.1.3) is QR
  version 5 (37 × 37 modules) for a main address, as today; the address alone is version 4 (33 × 33) in
  upper or lower case. Measured with `uqr` 0.1.3 on these strings, not on a phone.
- **Checksum:** unchanged. Bech32m over 62 to 63 characters, within the 90-character limit of the
  Bech32 format (BIP173) that every decoder here enforces (`MAX_STRING_LENGTH = 90` in the crate,
  `MAX_LENGTH = 90` in both SDKs): any error in at most 4 characters is detected, and a worse random error passes with a chance
  below 1 in 10^9 (BIP173; BIP350 keeps this for Bech32m and removes Bech32's insertion weakness). A P2PQH
  and a P2SLH address of the same program differ in the version character and the six checksum characters
  (`lt1p…arc0s3um0hy` against `lt1r…arc0sx2j9y3`: 7 characters); Bech32m detects any error in up to 4
  characters, so a single typo cannot turn one kind into the other. Every decoder requires a 32-byte
  program, so the length mutations BIP350 worried about cannot give another valid address.
- **Activation:** at genesis, nothing more: main decoders accept versions 3 and 4 from launch. With a later
  soft fork at height H, the decoder must also know whether savings outputs are active (see "What it would
  change"). Software released before the fork keeps refusing, safely.
- **Third-party software:** after activation, an integration built on a generic Bech32m address library
  that maps version to output version builds the right lock from a savings address, but it still needs a
  change before it pays one reliably: [POL-3] asks at least 6,000 units for a P2SLH output and 10,000 for a hybrid one
  (`DUST_LIMIT_P2SLH`, `DUST_LIMIT_P2HYB` in `crates/ltr-wallet/src/savings.rs`; the mempool checks them
  in `slh_dust_limit`, `crates/ltr-mempool/src/policy.rs`), against 5,000 for ordinary outputs. Code that
  knows one dust limit builds, for example, a 7,000-unit hybrid payment that `sendrawtransaction` refuses
  with RPC error -26 (`output of 7000 units is dust (version 4 needs 10000)`). An integrator that follows
  the proposed `docs/EXCHANGES.md` advice (refuse versions without an address) has also listed versions 1
  and 2 and must add 3 and 4. Before activation it is the case described above (refused by every Lataris
  node, at risk only if mined directly).
- **Against:** the kind is one character (`p`/`r`/`y`/`z`) in the fourth position; a person cannot see at a
  glance that an address is a savings address, so the wallet has to say so. Policy trees (0x05, ADR 0019)
  would get `lt1…` addresses the same way if they are ever adopted.

### B. Separate HRPs for savings outputs
One new HRP per network, for example `lts` (main), `tlts` (devnet), `rlts` (regtest), with the version
still in the data (3 or 4), so one HRP covers both kinds and the two checks agree.

Example: `lts1rqqqsyqcyq5rqwzqfpg9scrgwpugpzysnzs23v9ccrydpk8qarc0svrqxjx` (P2SLH, main).

- **Older wallets:** refuse (table above): Rust "unknown address prefix", the SDKs "unsupported address
  version 3" (their version check comes first), the faucet "This is not a main address" (wrong reason).
- **Length and QR:** one character longer: 63 on main, 64 on devnet and regtest. The web wallet's
  `lataris:` link stays QR version 5. The lower-case address alone moves from version 4 to version 5 (37 ×
  37): at error correction M, version 4 holds 62 bytes, and a main address is exactly 62 today. Upper case
  (alphanumeric mode) stays version 4.
- **Checksum:** as A over 63 to 64 characters. The checksum covers the HRP, so `lt1…` and `lts1…` cannot
  be confused by a substitution; an added or dropped `s` is an insertion or deletion, not in the
  guaranteed class, and is caught like a random error (undetected with a chance below 1 in 10^9).
- **Activation:** as A. The HRP makes the gate easy to state ("`lts` addresses are refused where savings
  outputs are not active") but the decoder still needs the activation state.
- **Third-party software:** an integration built on a generic address library checks the HRP against its
  network and refuses `lts1…` before and after activation until it is changed. This does **not** close the pre-activation
  risk above: `lt1r…` and `lt1y…` strings stay valid Bech32m under the `lt` HRP and still decode in such
  code. B's only difference is that old third-party code refuses honest savings addresses until it is
  updated, so a wallet that hands one out too early by mistake (no gate, or a wrong activation state) does
  not get it paid by that code. The price is every integrator adding the new HRPs before they can pay
  savings.
- **For:** visible to a person (`lts1` reads as "savings"). **Against:** three more HRPs in
  `Network::from_hrp` (`crates/ltr-primitives/src/network.rs`), the SDKs, the faucet, the URI parser's
  prefix list (`apps/wallet-web/src/uri.ts`), and a new HRP again for any later output kind, although the
  address format already has room for new output kinds as new versions under the same HRP.

### C. No addresses: savings only to one's own wallet
The state today, kept on purpose. The holder's own wallet makes every savings output itself (`migrate`, change
of a savings spend); a separate signer gets the key path through PSLT input record type 2 ([WAL-4],
[WAL-12]).

- **Older wallets:** nothing to paste, so nothing to refuse. A user who pastes the hex lock from
  `getsavingslock` into a send field gets "not a valid bech32m address: …" (`AddressError::Encoding`).
- **Length and QR:** none. The lock is shown as 68 hex digits (version, length, 32-byte program) with
  **no checksum**: a person who copies it into a hand-built transaction and makes a typo pays a lock
  nobody holds, and no tool notices.
- **Activation:** no interaction: savings stay inside one wallet whatever the answer to ADR 0016.
- **Cost to users:** to hold savings received from someone else (an exchange withdrawal, a salary), the
  payer pays an ordinary address and the receiver runs `migrate`: one more transaction and fee per batch,
  and each batch links the addresses it spends ("Privacy" under `migrate`, `docs/WALLET.md`). While the
  coins wait in an ordinary output they rest on ML-DSA alone (hidden behind the hash until spent, ADR 0015).
- A variant (C2) where the receiver drafts a PSLT paying its own savings lock and the payer adds inputs is
  not built: `createpslt` takes its outputs as addresses only, so no method makes such a draft today, and
  the payer's wallet would still have to show the payer a lock without an address or checksum.

### Comparison

| | A: version in data | B: separate HRP | C: none |
|---|---|---|---|
| Older Lataris software | refuses | refuses | n/a |
| Older third-party (generic address library) before activation, given a crafted `lt1r…`/`lt1y…` | may build the output; Lataris nodes refuse it (`[POL-2]`) | the same: B keeps `lt` | the same |
| Honest wallets hand out main savings addresses before activation | no (gated) | no (gated) | no |
| Older third-party, given an honest savings address after activation | builds the lock; needs the 6,000 / 10,000 dust limits | refuses until it adds the HRPs | n/a |
| Length, main / devnet / regtest | 62 / 63 / 63 | 63 / 64 / 64 | 68 hex digits, no checksum |
| Web wallet QR (`lataris:` link, ECC M) | version 5, as today | version 5 | none |
| Checksum | Bech32m, as today | Bech32m, as today | none |
| Changes needed | list of versions in every decoder | HRPs and versions in every decoder | none |
| Paying someone else's savings | yes | yes | no (pay, then `migrate`) |

## Recommendation
**A, gated on activation.** Reasons:
- It is the form [ADDR-1] already defines; only the list of versions changes, and the decoders, SDKs and
  vectors grow by two values, not three HRPs.
- Length, QR size and checksum strength are exactly today's.
- Every Lataris decoder released so far refuses it, so a mixed population of old and new wallets is safe.
- B is not safer before activation: third-party code built on a generic Bech32m address library already decodes
  `lt1r…` and `lt1y…` today (like every version from 3 to 16) under any option, and under A gated no
  honest wallet hands such a string out before activation. That risk is answered the same way under every option: nodes do not
  relay the output ([POL-2]), and `docs/EXCHANGES.md` can tell integrators to refuse versions without an
  address. B's one real difference is that old third-party code refuses savings addresses until it is
  updated, which only matters if a wallet hands one out too early by mistake. After activation, such code
  needs a change under A too: the per-kind dust limits (6,000 / 10,000 units) and, if it followed that
  advice, versions 3 and 4 added to its list. Under B it also needs the new HRPs.
- The visibility B gives is better given by the wallet's own words ("savings address, hybrid") on the
  Send and review screens, which any option needs anyway.

With either A or B, make the refusal explicit in [ADDR-1]: a decoder MUST reject a version that has no
address on its network (today only "Only versions 0x01 and 0x02 have addresses" says it), because
generic witness-address decoders do the opposite by default.

C is the right state **until activation** on main and devnet whatever is chosen, and the right permanent
answer only if savings are meant never to be paid by anyone but their holder.

## What it would change (if A is taken)
- **SPEC [ADDR-1]** (amended, no new rule): versions 0x03 and 0x04 have addresses on a network whose
  `slh_dsa_activation` is set and reached by the next block; everywhere else, and for every other version,
  decoders MUST reject. A decoder that has no chain state takes the activation state from its caller and
  rejects versions 0x03 and 0x04 unless the caller says they are active (see "Other decoders").
  **[WAL-12]**: drop "There is no address form for these locks"; say when a wallet
  shows a savings address. **[POL-3]**: a payment to a savings address follows its kind's dust limit.
- **`crates/ltr-primitives/src/address.rs`:** `AddressKind::P2slh` and `P2hyb`. This crate does not know
  activation (`crates/ltr-primitives/src/lock.rs`, `LockKind::Reserved`), so parsing and `from_lock` take
  the activation state from the caller (for example `parse_for(s, network, savings_active)`), and
  `from_lock` must not give an address to a reserved 0x03 or 0x04 output on main: `lock_json`
  (`crates/ltr-rpc/src/json.rs`) shows `address` for every lock `from_lock` accepts.
- **Every call site of `Address::parse_for`** passes that state: walletd (`bins/ltr-walletd/src/methods.rs`),
  node RPC (`crates/ltr-rpc/src/methods.rs`), explorer (`bins/ltr-explorer/src/queries.rs`), faucet
  (`bins/ltr-faucet/src/api.rs`), miner and pool (`bins/ltr-miner/src/main.rs`, `bins/ltr-pool/src/`),
  wallet labels, payment requests and messages (`crates/ltr-wallet/src/{labels,payreq,message,wallet}.rs`).
  Message signing stays P2PQH only ([WAL-11]); `message.rs` already refuses any lock that is not P2PQH.
  Whether the faucet, miner and pool pay savings addresses is not decided (below).
- **Wallet:** the payment dust check (`crates/ltr-wallet/src/wallet.rs`, `amount.units() < DUST_LIMIT`)
  uses 6,000 or 10,000 units for a savings address (`DUST_LIMIT_P2SLH`, `DUST_LIMIT_P2HYB` in
  `crates/ltr-wallet/src/savings.rs`); `getsavingslock` and the Savings page show the address and a QR;
  `is_mine_address` and labels know savings locks; Send, `decodepslt` and the CLI review name the kind.
- **Activation by a later soft fork:** activation is looked up from the genesis hash today
  (`WitnessRules::for_genesis`, `crates/ltr-consensus/src/params.rs`), which ADR 0016 notes is sound only
  for genesis or never. A height needs passing through first; then a sending wallet accepts a savings
  address once its node's next block is at or above the height, and refuses before with the reason
  (proposed text: "lt1y…: savings addresses cannot be paid on main yet: savings outputs are not active on
  this network"). A transaction sent early is refused by the mempool anyway ([POL-2]).
- **Other decoders:** `packages/sdk/src/address.ts` (`parseAddress(text, network?)`),
  `packages/sdk-python/lataris_sdk/address.py` (`parse_address(text, network=None)`) and
  `apps/faucet-web/src/address.ts` (`checkAddress(text, network)`) know no chain height, so with a later
  soft fork they cannot tell on their own whether savings are active. They would take a caller-supplied
  flag (for example `parseAddress(text, network, { savingsActive })`), **false by default**, and refuse
  versions 3 and 4 unless the caller passes true, having read the state from a node (a proposed node RPC
  field, not designed here). A static per-network table would accept `lt1y…` on main before the height
  and is not allowed. The exception is a network whose activation is at genesis (regtest today, and main or
  devnet if ADR 0016 chooses genesis there), where a static table is correct. Also: the vectors in
  `scripts/vectors/bech32m_ref.py` and the rule vectors (`crates/ltr-chain/examples/rule_vectors.rs`,
  `scripts/vectors/rules_check.py`); the address fuzz target (`fuzz/fuzz_targets/address.rs`) keeps its
  round-trip check.
- **Tests (each would fail without the change):** a regtest `rlt1r…`/`rlt1y…` address round-trips and pays
  the [LOCK-6]/[LOCK-7] lock; the same string is refused on a network where savings are inactive; the
  existing `rejections` test moves its unsupported-version case from 3 to 5; a payment of 9,999 units to a
  hybrid address is refused.
- **Docs:** `docs/WALLET.md` "Savings", `docs/EXCHANGES.md` (refuse versions without an address; pay
  savings addresses only once active, with each kind's [POL-3] dust limit).

## Not decided
1. A, B or C (the recommendation above is A, gated on activation).
2. Genesis or a later soft fork for savings on main (ADR 0016); devnet's activation too. Under A or B the
   address format can be fixed before either, and stays refused until then.
3. Whether P2SLH (0x03) gets an address at all, or only hybrid (0x04), the kind the wallet recommends.
4. With B: the HRP names.
5. The restore gap: [WAL-12] keeps 5 unused savings keys (`SAVINGS_GAP`, `crates/ltr-wallet/src/savings.rs`).
   Handing addresses to payers (invoices, [WAL-8]) makes more than 5 unpaid ones likelier, and a restore
   then misses coins beyond the gap. A larger gap costs SLH-DSA key generation time, not measured here.
6. Whether invoices and `lataris:` links may carry savings addresses, and whether the faucet, miner and
   pool pay them.
7. With a later soft fork: how stateless decoders (the SDKs, the faucet page) learn the activation
   state. The draft above proposes a caller-supplied flag that is false by default. Built since: the
   SDKs take the flag, and the node reports the state in `getblockchaininfo` (docs/RPC.md, "Savings
   outputs"), whose `savings.address_versions` is its value. The faucet page still takes no savings address.
8. Watch-only wallets: an SLH-DSA public key needs the secret seeds to compute ([WAL-12]), so a watch-only
   wallet cannot make savings addresses without a key bundle ([WAL-6]) that carries them.

**Not tested or measured.** No code was written for this draft. The example strings were computed with
the repository's Python Bech32m reference and the QR versions with `uqr` 0.1.3, once each; no phone or
other wallet scanned them. Nothing here has been reviewed outside this project.
