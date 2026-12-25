# Signer specification (draft): hardware and air-gapped signers for Lataris

**Status: draft, version 0 (2026-12-07).** What a device that holds Lataris keys and signs offline (a
hardware wallet, an air-gapped computer, a phone kept offline) must derive, check, show and refuse. The Lataris
Android app can be one, a phone kept offline (section 11); no hardware device exists yet. The normative rules are SPEC §5 and §9, quoted here with their identifiers; anything this
page adds is marked **(proposal)** and is not a rule until it is in SPEC. The reference behaviour is
`ltr-wallet-cli sign` (`crates/ltr-wallet`, `Wallet::review_pslt` and `Wallet::sign_pslt_with`). The main network is live
(since 2026-12-14) and its coins may have value to people.

The keywords MUST, SHOULD and MAY are used as in RFC 2119.

## 1. Keys
- **Mnemonic ([WAL-1]).** BIP39, English wordlist, **24 words only** (256-bit entropy); any other length or a
  bad checksum is refused. `seed = PBKDF2-HMAC-SHA512(NFKD(mnemonic), "mnemonic" ‖ NFKD(passphrase), 2048, 64
  bytes)`.
- **Derivation ([WAL-2], ADR 0008), hardened only, SLIP-0010 style:**
  - master: `I = HMAC-SHA512(key = "Lataris ML-DSA seed", seed)`, `k = I[0..32]`, `c = I[32..64]`;
  - child `i` (`0 ≤ i < 2^31`): `I = HMAC-SHA512(key = c, 0x00 ‖ k ‖ ser32be(i + 2^31))`;
  - path `m/204'/coin'/account'/change'/index'`: `coin` 0 on main, 1 on devnet and regtest; `change` 0 for
    receive, 1 for change; `account` 0 for single-key addresses, 1 for multisig keys ([WAL-7]);
  - the leaf `k` is the FIPS 204 seed ξ: `(pk, sk) = ML-DSA-65.KeyGen_internal(ξ)`; the address is the P2PQH
    address of `pk`: version 0x01, program `TaggedHash("LTR/p2pqh", pk)` ([LOCK-2], [ADDR-1]).
- **No other keys (normative, ADR 0015, review finding R-04).** A device MUST derive every key this way and
  MUST NOT import or create a key from anything else, raw secret keys included. Only then can a coin's holder
  ever prove ownership with ξ under the dormant rescue rule (`docs/lips/draft-rescue.md`).
- **Sizes:** an ML-DSA-65 public key is 1,952 bytes, a secret key 4,032 bytes, a signature 3,309 bytes. A
  device with little memory SHOULD keep only the seed and derive ξ, then the key, when it needs one.
- **Not to implement yet:** SLH-DSA keys (purpose 205', ADR 0016) and hybrid keys. They are active on regtest
  only and no wallet account uses them. Policy-tree keys (ADR 0019) are a draft.
- **Vectors:** `testdata/wallet/bip39.json` ([WAL-1]), `testdata/wallet/derivation.json` (seed, master key
  and chain code, ξ along paths; written by `scripts/vectors/wallet_ref.py`, which shares no code with the
  node), `testdata/acvp/` (ML-DSA-65, NIST ACVP).

## 2. Network
A PSLT names its network by the **genesis hash**, and every signature commits to it (§5). A signer MUST
refuse a PSLT for a genesis hash it does not hold ([WAL-4]). It SHOULD show the network's name on every
screen of a review except for main. Prefixes: `lt` main, `tlt` devnet, `rlt` regtest ([ADDR-1]).

The genesis hashes are in SPEC §6.1. Main's is the launch block's, made by the genesis ceremony on 2026-12-14
(`docs/GENESIS.md`; `contrib/genesis/main-result.json`); before it the code held a provisional one. A device
built with that earlier main hash would sign for a network that does not exist, which is harmless but useless: it
needs an update.

## 3. What a signer reads
**PSLT ([WAL-4]):**
```
pslt     = "pslt" 0xFF ‖ version u8 (1 or 2) ‖ genesis_hash (32) ‖ tx (§3, witnesses empty or filled)
         ‖ for each input:  spent TxOut (§3) ‖ key_hint
         ‖ for each output: role u8 (0 = payment, 1 = change)
         ‖ version 2 only: records (global) ‖ for each input: records ‖ for each output: records
key_hint = 0x00 (none) | 0x01 ‖ path as 5 × u32 (indexes without the hardened bit)
records  = CompactSize count (≤ 1,000) ‖ count × (CompactSize type ‖ CompactSize length ‖ value)
```
- Decoding is canonical; trailing bytes and non-minimal encodings are refused ([SER-1]–[SER-6]); caps are
  checked before allocating (§3: at most 20 witness items of at most 40,000 bytes each).
- Records are in strictly increasing type order. **Input record type 1** is the P2PQMS policy the input
  spends ([LOCK-3]) and MUST hash to the spent program. Records of a type the signer does not know MUST be
  kept and written back unchanged.
- A key hint MUST be a [WAL-2] path: purpose 204, change 0 or 1, every index below 2^31; any other hint makes
  the PSLT malformed. Hints and roles are written by whoever built the PSLT, possibly a compromised online
  machine: **a signer never believes them** ([WAL-4]).

**Animated QR ([WAL-10]).** The PSLT arrives as frames `LTRP/<seq>/<total>/<checksum8>/<payload>`: `seq` 1 to
`total`, `total` 1 to 4,096, both decimal without sign or leading zeros; `checksum8` the first 4 bytes of
SHA-256 over the whole PSLT as 8 uppercase hex digits; `payload` the slice (at most 2,500 bytes) in RFC 4648
base32, uppercase, unpadded, unused trailing bits zero. Every character is in the QR alphanumeric set. A
reader takes frames in any order, ignores a copy of a frame it has, refuses a malformed frame, a frame
whose `total` or `checksum8` differs from the first (another PSLT), and a frame whose `seq` it has with other
data; it holds at most 1 MiB of payload; it joins the slices in `seq` order once all are read and refuses
the result unless the checksum matches. Then the PSLT goes through every check below.

Vector (from `crates/ltr-wallet/src/frames.rs` and `apps/wallet-web/src/frames.test.ts`, recomputed for this
page with Python's `hashlib` and `base64`): the 19 bytes `Lataris PSLT frames` at 8 bytes per frame are
```
LTRP/1/3/78C05E60/JRQXIYLSNFZSA
LTRP/2/3/78C05E60/KBJUYVBAMZZGC
LTRP/3/3/78C05E60/NVSXG
```

## 4. Which inputs to sign
- **P2PQH input:** sign only if the spent lock is the P2PQH program of a key the signer holds ([WAL-4]). A
  key hint says where to look; the key derived from it signs only if its program equals the spent lock's.
- **P2PQMS input (a cosigner, [WAL-7]):** sign only if the spent program is the P2PQMS program of one of the
  signer's own setup's policies, whatever the policy record claims; sign in the signer's own slot. The
  witness is `[policy, s_1, …, s_n]` with empty items for keys that have not signed; keep the signatures
  already there.
- **Anything else:** do not sign. Data carriers cannot be spent ([LOCK-1]); versions 0x03 and up are not
  wallet outputs on main or devnet ([LOCK-5]).
- **Signing:** `sighash(i)` as SPEC §5 defines it (genesis hash, `SIGHASH_ALL`, version, lock time, and
  SHA-256 over all prevouts, spent values, spent locks, sequences and outputs, then the input index).
  ML-DSA-65 in pure mode over the 32-byte `sighash(i)` with the context `"LATARIS/tx/v1"` ([SIG-2]); the
  hedged (randomised) variant SHOULD be used. The five SHA-256 sub-hashes are the same for every input:
  compute them once.

## 5. Which outputs are the signer's own
This is the check that stops a compromised online machine from labelling the attacker's output as "change"
(`docs/THREAT_MODEL.md`; test `the_signer_judges_change_by_its_own_keys` in `crates/ltr-wallet/tests/wallet.rs`).
- An output is **the signer's own** when its lock is the P2PQH program of a key the signer holds, or, in a
  multisig setup, the P2PQMS program of one of its own setup's policies ([WAL-4], [WAL-7]). Every other output
  **leaves the wallet**.
- A signer MUST refuse a PSLT that labels as change an output that does not pay it. **There is no override.**
- **Savings outputs (versions 0x03 and 0x04)** protect a coin only from the height that activates them on the
  network ([LOCK-6], [LOCK-7]); before it anybody can spend one ([LOCK-5]), also one that carries the signer's own
  savings key. Where they are not in force, such an output leaves the wallet, and a change label on it is refused.
  A signer that follows no chain cannot know the height. The reference then counts the output as leaving the wallet
  and says why, but does not refuse a change label on an own savings **change** key: after the height that is the
  change of every savings payment (`PsltReview::notices`, `crates/ltr-wallet/src/pslt.rs`; `notices` and, by name,
  `notice_items` in `decodepslt`). The pages show it above the button that signs. On a network without a
  height it derives no savings keys, and such an output is somebody else's.
- **Stateless devices (proposal).** A desktop wallet knows its keys from its key pool; a device that keeps
  only the seed must derive a key to recognise it, and outputs carry no key hint in [WAL-4]. Until SPEC has
  one, a device SHOULD search the change chain (`change' = 1`) of its account from index 0 up to a limit it
  states in its documentation, caching the 32-byte programs it derives, and treat an output it does not find
  as leaving the wallet; a change label on such an output then makes it refuse, as above. The proposal for
  a later LIP: a **per-output record carrying a key path** (the 5 × u32 of `key_hint`), read like an input's
  hint, as a pointer only: the output counts as own only if the key derived there has that output's program
  **and the path is within bounds**:
  - purpose 204, the coin type of the PSLT's network, the signer's own account (0 for single-key; a multisig
    signer judges by its setup's policies, not by paths), and `change' = 1`;
  - an index no higher than a bound the device states and enforces: its search limit above, or the highest
    change index it knows to be used plus the [WAL-5] gap of 20, whichever is smaller.

  A path outside these bounds is treated as if there were no record: the output leaves the wallet, and a
  change label on it makes the signer refuse with no override. Without the bound, a compromised online
  machine could send "change" to a valid but far-away path of the signer's own seed
  (`m/204'/coin'/7'/1'/2147483000'`, say); the device would derive it, find a match and sign, and no restore
  from the 24 words would ever scan that path ([WAL-5] scans 20 past the last used address), so the coins
  would be lost to their holder unless the attacker gave the index back. Hardware wallets for other coins bound
  change paths for the same reason. The reference wallet is bounded already: it recognises only keys in its
  key pool, which [WAL-5] keeps 20 or more past the highest used index; the Android app's offline signer, which
never sees the chain, recognises the first 1,000 keys of each chain and exports no key past them (section 11). A reader that does not know the
  record keeps it ([WAL-4]), so adding it breaks no signer. The record type number is to be assigned by that
  LIP.

## 6. What to show, and when to refuse
Before signing, on the device's own screen ([WAL-4] requires the outputs and the fee; the rest is
recommended):

| Show | How |
|---|---|
| Network | its name, unless main |
| Each output that leaves the wallet | the **whole address** (never shortened; groups of 4 or 5 characters help reading) and the amount as an exact decimal of LTR with 8 decimals, from integer units, never through floating point |
| Each output to a P2PQMS address of someone else | the same, marked as a multisig address (version 2) |
| Own change outputs | marked as change, with the amount (MAY show the path) |
| Own receive outputs | marked as paying this wallet |
| A data-carrier output | marked as data, value 0, with its bytes in hex (at most 80) |
| Amount leaving the wallet | the sum of the outputs that leave the wallet ([WAL-4]: SHOULD show) |
| Fee | `Σ spent values − Σ output values`, from the spent outputs in the PSLT, which is sound because every signature commits to them ([SIG-1]); refuse a negative result |
| Fee rate | fee ÷ the signed transaction's vsize (below), in units/vB |
| A multisig input | `m`-of-`n`, this signer's slot, signatures already present |
| Delays | an absolute lock time that is a time (≥ 500,000,000), and any input whose sequence sets a relative lock (version ≥ 2, bit 31 clear, [TX-8], [TX-9]) |

Refuse:
- a PSLT for another genesis hash, a malformed PSLT or hint, a policy record that does not hash to its
  program ([WAL-4]);
- a PSLT that labels as change an output that does not pay the signer (no override) ([WAL-4]);
- unless explicitly overridden for this signature: a fee rate above **1,000 units/vB**, or a fee larger
  than the amount leaving the wallet ([WAL-4]: SHOULD). The override MUST be a separate, deliberate step,
  never the default button. **When nothing leaves the wallet** (a consolidation, a payment to oneself), the
  reference applies only the fee-rate limit: `PsltReview::refusal` in `crates/ltr-wallet/src/pslt.rs` checks
  the fee against the amount leaving only when that amount is above zero. A device SHOULD do the same, so
  that consolidations do not train users to press the override. This exemption is not in [WAL-4]'s wording
  (any fee is larger than an amount of 0); it is listed in `docs/KNOWN_ISSUES.md` until SPEC states it;
- **(proposal, stricter than [WAL-4])** a transaction that creates an output of a reserved version
  ([LOCK-5]: wallets MUST NOT create them; on main they are anyone-can-spend), or of version 0x03 or 0x04
  where they are not active.

The fee cap of the wallet service (100 units/vB and 0.01 LTR by default, `docs/WALLET.md`) limits what the
service builds; it is not a signer rule.

**Signed size, for the fee rate.** `weight = 4 × len(base) + len(witnesses)` ([TX-2]), `vsize = ceil(weight /
4)` ([POL-1]). For an input not signed yet, count the witness it will have: P2PQH `[pk, sig]` is 5,268 bytes
(a count byte, then 3 + 1,952 and 3 + 3,309 with their lengths), so a signed P2PQH input weighs 160 + 5,268 =
5,428 WU; a P2PQMS input `[policy, s_1 … s_n]` has the policy and `m` signatures of 3,309 bytes, each with its
CompactSize length, and `n − m` empty items of one byte.

## 7. What a signer returns
The PSLT, not a network transaction: same records, byte for byte, including unknown ones, with the new
signatures in the witnesses. As frames ([WAL-10]) or a file. A device chooses its frame size (1 to 2,500
bytes; the wallet service's default is 300, the Android app's offline signer uses 1,000); a signed P2PQH input adds
about 5.3 KB, so larger frames help.
An PSLT is final when every input has a valid witness; whoever broadcasts finalizes it.

## 8. Message signatures ([WAL-11])
A device MAY sign messages. If it does:
- only with a P2PQH key (version 0x01), never a multisig one;
- `digest = TaggedHash("LTR/message", magic ‖ message)` with the network's P2P magic (§6.1), signed with
  ML-DSA-65 under the context `"LATARIS/msg/v1"`, never `"LATARIS/tx/v1"`; the proof is `0x01 ‖ pk (1,952) ‖
  signature (3,309)`, 5,262 bytes, in standard base64 with padding (7,016 characters);
- the message is any UTF-8 text of at most 65,536 bytes, signed byte for byte (no trimming, no line-end or
  Unicode normalisation);
- **show** the network, the whole address and the whole message exactly as signed, with line ends,
  trailing spaces and non-printing characters made visible, and its length in bytes;
- **warn** that the proof contains the address's public key, which [LOCK-2] otherwise keeps hidden until
  the coins are spent (`docs/WALLET.md`, "Signing messages").

Vector: `testdata/wallet/message.json`, checked by `scripts/vectors/message_ref.py`.

There is no standard QR transport for a message request or a proof: [WAL-10] frames carry PSLTs only, and
a 7,016-character proof is beyond one QR code. **(Proposal)** a frame prefix of its own, by a later LIP.

## 9. Conformance checks for an implementation
A device SHOULD pass, at least:
1. every case of `testdata/wallet/bip39.json` and `derivation.json`, and the ML-DSA-65 ACVP cases;
2. the frames vector above; frames shuffled, copied, missing, mixed with another PSLT's, a copy with other
   data, and over 1 MiB;
3. a PSLT for another network (refused); a malformed hint (refused); a policy record that does not hash to
   the spent program (refused); version 1 and version 2 PSLTs (both read); an unknown record (kept
   unchanged);
4. a PSLT whose change label points at a foreign output (refused, no override); one whose change is real
   (shown as change);
5. a fee rate of exactly 1,000 units/vB (signed) and 1,001 (refused unless overridden); a fee equal to the
   amount leaving (signed) and one unit more (refused unless overridden); a transaction in which nothing
   leaves the wallet, with a fee above 0 and a rate at most 1,000 units/vB (signed, as the reference does);
6. a 2-of-3 input signed in its own slot, the other signatures kept;
7. `testdata/wallet/message.json`;
8. once the per-output path record exists: a change label on an output paying the signer's own key at a path
   outside the bounds of section 5 (another account, or an index past the stated bound): refused, no
   override.

The same behaviours are tested in the reference wallet (`crates/ltr-wallet/tests/wallet.rs`,
`bins/ltr-walletd/tests/walletd.rs`). A shared JSON file of PSLT review vectors (input PSLT, expected
display, expected refusal) does not exist yet; **(proposal)** it would let a device check itself against the
reference without running Rust.

## 10. Open
- The per-output key-path record (section 5), and a frame format for messages (section 8): proposals for a
  LIP.
- SLH-DSA and hybrid inputs, and policy-tree branches (ADR 0019: a signer would show the branch, its keys and
  its lock): after the decisions on ADR 0016 and ADR 0019.

## 11. A phone as offline signer
> **Not in the released apps.** The offline signer is built and tested as described here, but the released
> Android app does not offer it and a computer's wallet shows no door to it
> ([KNOWN_ISSUES.md](KNOWN_ISSUES.md), "Wallet"). It runs in the emulator test's build only.

The Lataris Android app has an **offline signer** mode ([ANDROID.md](ANDROID.md), "Offline signer"): the phone keeps
a single-key wallet, starts no light client and opens no connection, and signs PSLTs that a watch-only wallet on a
computer builds. Phone and computer exchange animated QR codes only. The phone runs the reference wallet itself
(`Wallet::review_pslt`, `Wallet::sign_pslt_with`, through the wallet service's `decodepslt` and `signpslt`), so the
checks of section 9 that the reference passes, it passes with the same code.

**How it meets this page.**
- **Keys (section 1).** A wallet is created (24 words) or restored from its words; nothing else imports a key.
- **Network (section 2).** A PSLT for another genesis hash is refused; the review names the network on a test
  network and is silent on main.
- **What it reads (section 3).** The PSLT's `LTRP/` frames, by the camera or pasted, through the same frame reader
  as the web wallet (`apps/wallet-web/src/frames.ts`, the vector of section 3), then the wallet's own decoder.
- **Own outputs (section 5).** The phone keeps a key pool, so the "stateless devices" proposal does not apply: an
  output is its own only if it pays one of the **1,000 keys of each chain from index 0** that the phone derives
  (`node::SIGNER_KEYS` in `apps/mobile/src-tauri/src/node.rs`), and that is the stated bound. The phone exports no
  key past them, so a watch-only wallet made from its exports never builds change it cannot recognise. The phone
  never sees the chain, so it cannot bound change by the highest index used: a compromised computer can put change
  at any index the phone exported, more than 100 past the last one used (one batch of 150 is enough). A restore
  from the words with the default window of 100 would not find it; `rescan` with a `gap` of 1,000 does
  (`docs/WALLET.md`, "The address window"). The coins are not lost, and the review says so on screen: it shows the
  index of every own change and receive output, and at index 100 or more it warns that a restored wallet may not
  find the coin until a rescan with a larger window.
- **What it shows (section 6).** On the phone's own screen: every output that leaves the wallet with its whole address
  in groups of 4 and its amount as an exact decimal of LTR with 8 decimals from integer units (marked "multisig
  address" for version 2); own change and own receive outputs, marked; data outputs, with their bytes in hex; the
  amount leaving the wallet, the fee, the fee rate and the coins spent; coins that are not the wallet's (not signed);
  an absolute lock time that is a time, and every relative lock (version 2 or more, bit 31 clear, in blocks or in
  units of 512 seconds). It shows the index of own change and receive outputs (the MAY of the change path; the
  index comes from the phone's own key pool, `key_index` and `path` in `decodepslt`), and it has no multisig input
  to show: the phone holds single-key wallets only.
- **Refusals (section 6).** The reason comes from the reference (`refusal` in `decodepslt`, `PsltReview::refusal`): a
  change label on an output that does not pay the phone is refused with no override; a fee rate above 1,000 units/vB,
  or a fee above the amount leaving the wallet, is signed only after a separate tick ("I checked the fee and want to
  sign it anyway") and a separate, secondary button ("Sign with this fee"); the ordinary button stays disabled. The
  reserved-version refusal remains a proposal: neither the reference nor the phone applies it.
- **Signing.** The review is shown while the wallet is locked, so it judges the outputs by the wallet's database
  (`verified` false). The wallet is unlocked for 60 seconds by its password or biometric unlock; the phone then
  decodes the PSLT again, with the keys derived from the seed, and signs only if that review is `verified` and
  counts every input and output as the wallet's own, or not, exactly as the one shown (a database altered to show
  someone else's output as change stops here). It signs, and is locked again at once; the phone checks that the
  signed PSLT is the payment it showed before it shows it.
- **What it returns (section 7).** The PSLT, as `LTRP/` frames of 500 bytes.
- **Messages (section 8).** The phone does not sign messages.

**The watch-only export.** The phone hands its public keys to the computer as an animated QR code. It is a format of
this wallet, not of SPEC: the computer turns it into the [WAL-6] keys it holds, and a watch-only wallet made from it is
the same as one made from the bundle file (`crates/ltr-wallet/src/watchframes.rs`).
```
export = "ltrw" 0xFF ‖ version u8 (1) ‖ genesis_hash (32) ‖ count u32 LE
       ‖ count × (path as 5 × u32 LE, indexes without the hardened bit ‖ public key (1,952))
frame  = LTRW/<seq>/<total>/<checksum8>/<payload>
```
- The frames follow every rule of [WAL-10] in section 3 (sizes, any order, copies, the checksum over the whole
  export, at most 1 MiB, so at most 531 keys), with `LTRW` in place of `LTRP` so that a reader never takes one for
  the other.
- A reader refuses an export of another network or version, no keys, trailing bytes, a path that is not a single-key
  [WAL-2] path of that network (purpose 204, its coin type, account 0, change 0 or 1, every index below 2^31), and a
  path or key given twice (`watch_export_invalid`, `watch_export_wrong_network`).
- The phone exports 50 (the default), 100 or 150 receive keys and as many change keys at a time, from a chosen
  index, within its 1,000, in frames of 500 or 1,000 bytes (2,000-byte frames make codes of some 3,200 characters,
  QR version 40, too dense to offer). 150 of each is about 592 KB; 50 of each is about 198 KB: some 400 frames of
  500 bytes (the default, about 160 seconds a loop at 400 ms a frame) or 200 frames of 1,000 bytes (about 80
  seconds). The smaller frames are the default because a camera reads them far more often
  (`apps/mobile/scripts/qrcamera.mjs` simulates one; [KNOWN_ISSUES.md](KNOWN_ISSUES.md), "Wallet"). None of this
  has been measured with a real phone and camera yet. Both screens show the network, the number of keys, both ranges and the first receive
  address, to be compared before the computer uses the wallet.
- Every key the export carries is checked against the seed first (review finding M5): a key read from the
  wallet's database counts only once an unlock in this process has checked it, so the export asks for the
  wallet's password (or biometric unlock) and locks the wallet again once the code is shown. A key the seed does
  not derive stops the export (`wallet_inconsistent`); the comparison of the first address on both screens cannot
  catch a swapped database, because the phone would show the same swapped key.

**On the computer.**
- The web wallet's first screen, "Watch a wallet kept on an offline phone", reads the export by camera or paste,
  shows what it holds, and creates the watch-only wallet once the person confirms that the network and the first
  receive address match the phone (`decodewatchframes`, then `createwatchonly` with the frames).
- The desktop app's watch-only card takes the frames pasted, or a text file of them, as well as the bundle file; it
  cannot use a camera.
- The watch-only wallet scans from block 0. It builds the PSLT; its review points to "Show it to your phone", which
  shows the PSLT as an animated QR code (Transfer). The signed PSLT read back on Transfer is finalized and sent.
- Later batches of keys are added with `importwatchkeys` (the command-line client, or the desktop app's card).

**Decided here, where this page left the choice.**
- The bound of section 5 is the key pool: 1,000 keys per chain from index 0. Its cost, change a restore may miss
  (above), is shown on screen rather than prevented: a smaller bound would not remove it, since every later batch
  starts past the default window.
- Going back online needs the wallet's password as well as the confirmation: the app checks it through the
  wallet service (with its wait after wrong passwords), so a script in the page cannot take the keys online. The
  mode is one for both networks, so the password must open every wallet on the phone, whichever network it is on
  (decided by the wallet files on disk, not by the wallet the running service holds): a switch to a network without
  a wallet, or a wallet made there with a known password, takes no key online. Entering the mode with a wallet
  asks for the same password, so no one enters a mode they cannot leave.
- The per-output key-path record is not used. The reserved-version refusal and message signatures are not
  implemented.
- The signed frames are 500 bytes. The wallet locks after every signature and after every export.
- The export format above is the app's own; it needs no LIP because it carries [WAL-6] keys only.

Tested: `apps/mobile/src-tauri/tests/offline_signer.rs`, which runs the export, a PSLT built by the computer's
watch-only wallet, the phone's review and signature and a regtest node accepting the transaction, with the refusals
of a forged change label (no override) and of a fee rate above the limit (signed only with the override);
`tests/offline_mode.rs` (no socket left after any step in the mode, a review and a signature included);
`lib.rs`'s tests (going online needs the password of every wallet on the phone, also from another network; entering
the mode with a wallet needs it too); `bins/ltr-walletd/src/offline.rs`; `crates/ltr-wallet`'s
watch-frame tests and `wallet::verify` (an export never hands out a key unchecked against the seed; the review's key
paths); the web wallet's `src/signer.test.ts` (the far-index warning, the second review after the unlock, and the pages' sign and export
sequences: nothing is signed when the second reading judges an output otherwise, and the wallet is locked again
after a signature and an export, on an error too) and
`src/pages/Signer.test.ts` (when the Sign button is offered, the password to go online and to enter the mode, Settings' connection).
