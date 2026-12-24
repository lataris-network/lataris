# Custody: 2-of-3 multisig with an air-gapped signer

A guide to holding LTR so that no single machine, person or place can spend it or lose it: a 2-of-3 multisig
setup ([WAL-7], P2PQMS outputs [LOCK-3]) in which one cosigner never touches a network, payments cross the
air gap as PSLTs ([WAL-4]) on paper-free animated QR codes ([WAL-10]), and each cosigner keeps a recovery
card ([WAL-9]). Every command below exists in this repository (`docs/WALLET.md` is the reference).

**The main network is live** (since 2026-12-14), and its coins may have value to people. Rehearse this
setup on regtest or the testnet first: testnet coins have no value.

## The setup
| Role | Holds | Machine |
|---|---|---|
| Cosigner A | its 24 words; its multisig wallet | an ordinary computer that signs (no service needed) |
| Cosigner B | its 24 words; its multisig wallet | **air-gapped**: never connected to a network; it reads and shows QR codes, or takes removable media |
| Cosigner C | its 24 words | a different place and person (a safe deposit box, a trusted party); signs only when A or B is lost |
| Coordinator | no key: the three cosigners' public key bundles | online, with `latarisd` and `ltr-walletd`: watches the addresses, builds payments, combines signatures, broadcasts |

Any two of A, B and C can spend. One lost or stolen cosigner costs nothing: the other two still spend, and a
thief with one set of words cannot. The coordinator can lie about what it builds, but it cannot sign, and
every signer checks what it signs (below).

Why the keys travel in bundles: ML-DSA keys have no public derivation (ADR 0008), so there are no extended
public keys. Each cosigner exports a batch of public keys from **account 1** (`m/204'/coin'/1'/chain'/index'`,
separate from its single-key addresses in account 0) and every multisig wallet holds all three batches in one
agreed order. The address at each index pays the 2-of-3 policy of the three keys at that index.

## Making it
These commands work in bash and zsh. Enter the wallet password without echo first:
`printf 'Wallet password: '; stty -echo; IFS= read -r LTR_WALLET_PASSWORD; stty echo; echo; export LTR_WALLET_PASSWORD`.

1. **Each cosigner, on its own machine:** create its wallet (write the 24 words down; see "Recovery cards")
   and export its multisig keys:
   ```sh
   ltr-wallet-cli --network regtest --walletdir ~/signer create
   ltr-wallet-cli --network regtest --walletdir ~/signer export-watch --multisig --count 1000 > a.json
   ```
   A bundle of 1,000 keys per chain is megabytes of public keys: too large for QR codes (a [WAL-10] reader
   holds at most 1 MiB, so one bundle as `LTRW/` frames carries at most 265 keys per chain). Bundles travel on removable media in both
   directions, once each: B's bundle leaves B, and A's and C's bundles go **to** B once, for steps 2 and 4
   (and again for each later key batch, "Running out of addresses"). Use new media, written once
   (write-once discs, or a new drive never used elsewhere), carrying nothing but the bundle files; check each
   file's SHA-256 on B against the sums compared in step 2 before using it. Apart from these bundle
   transfers, nothing goes to B but PSLTs, as frames.
2. **Agree on the order** (A, B, C) and check the bundles: each cosigner computes `sha256sum` of all three
   bundle files it holds, and the cosigners compare the sums over a second channel (a call, in person). A
   coordinator given another bundle would make addresses that the cosigners cannot spend from. Where a
   cosigner runs `ltr-walletd`, `createmultisig` with `dry_run: true` gives the setup's fingerprint
   (`setup_id`) before anything is written: the same on every machine only for the same keys in the same
   order, and the same as `setup_id` in step 5. Give it to `createmultisig` as `setup_id` and a setup that
   differs is refused.
3. **The coordinator:**
   ```sh
   { echo '['; cat a.json; echo ','; cat b.json; echo ','; cat c.json; echo ']'; } |
       ltr-wallet-cli --network regtest call createmultisig 2 -
   ```
   It scans the chain before it hands out an address (the keys may have been used before): `getnewaddress`
   answers once `getwalletinfo` shows `rescanning: false`.
4. **Each signing cosigner (A and B)** creates its multisig wallet once, offline, from its words and the
   three bundles in the agreed order; it prints which cosigner it is. The command reads the 24 words on
   standard input. Type them without echo into a shell variable and pipe them in; never save them to a
   file (deleting a file does not erase it from an SSD, a backup or a synced folder):
   ```sh
   printf '24 words: '; stty -echo; IFS= read -r LTR_WORDS; stty echo; echo
   printf '%s\n' "$LTR_WORDS" |
       ltr-wallet-cli --network regtest --walletdir ~/a-multisig create-multisig --threshold 2 \
       a.json b.json c.json
   unset LTR_WORDS
   ```
   (`printf` is a builtin of bash and zsh, so the words do not appear in the process list.) The wallet refuses a setup in which a key appears twice, keys outside account 1, or
   another network's keys. It also checks its own bundle against its words: every key in this cosigner's
   place in the order, at every index, must be the key the words derive there. A bundle of its own that was
   changed on the way, or another wallet's bundle in its place, is refused.
5. **Check every deposit address twice.** The signers never see deposits, so unchecked, the coordinator
   alone decides where deposits go. Check each address **before it is shared** (not only the first, and not
   only at setup) on a machine the coordinator cannot reach:
   - **Offline, on B** (or A): its multisig wallet holds the whole setup, so it computes the setup's
     addresses itself, with no node or network:
     ```sh
     ltr-wallet-cli --network regtest --walletdir ~/b-multisig check-address rlt1… --index <n>
     ltr-wallet-cli --network regtest --walletdir ~/b-multisig addresses --start 0 --count 20
     ```
     `<n>` is the index the coordinator gave the address at (`validateaddress` on the coordinator shows
     its `index`). `check-address --index` must answer `mine: true` and the same `setup_id` as the
     coordinator's `getwalletinfo`; otherwise it exits 1 saying the address is not this setup's at that
     index (or, past the keys B holds, that B needs the later key batch first). The `setup_id` (40 digits:
     compare all of them) is a hash of the threshold and of every key in every batch, cosigner by cosigner in the agreed order: the
     same id means the same keys at every index. It changes with each key batch, so B and the coordinator
     show the same id only once both hold the same batches. Setup ids printed by earlier builds differ
     (they covered only the keys at index 0): compare ids printed by this version on both machines. It computes one address per
     chain, however far the index is; without `--index` it searches only the first `--search` indices
     (1,000 by default, at most 10,000). `addresses` prints a range
     of deposit addresses ahead of time (the P2PQMS address of the three keys at each index, in the agreed
     order, with the network's prefix: exactly what the coordinator hands out at that index), so a batch
     can be compared at once. The address crosses to B by hand or on the write-once media of step 1;
     nothing else does.
   - **Or online, on a second coordinator:** a watch-only coordinator from the same checked bundles on
     another machine, with another account and configuration (`createmultisig`), whose
     `validateaddress <address>` must answer `mine: true`, meaning the address pays a 2-of-3 policy of the
     checked bundles.

   An address from a coordinator compromised after setup then fails the check. Two machines would have to be
   compromised in the same way to pass a wrong address; the offline check is the stronger of the two, as B
   is never online. What neither checks: the bundles themselves (step 2 does), and the payer sending to the
   address shown (show it to the payer from the checked copy).

C does not need a multisig wallet until it signs; its bundle is in every wallet already.

## Paying
1. **Coordinator:** build the payment as a PSLT and show it as animated QR frames:
   ```sh
   ltr-wallet-cli --network regtest call createpslt '{"rlt1…": "3"}' 2 > unsigned.json
   ltr-wallet-cli frames encode <PSLT base64> --frame-bytes 300      # one frame per line
   ```
   The web wallet's "Move a payment" page shows the frames as an animated code (a frame every 0.4 s, with
   Pause, Previous and Next) and reads them with the camera.
2. **Each signer:** read the frames (`ltr-wallet-cli frames decode`, one per line on standard input, any
   order, copies ignored; the PSLT is refused unless its SHA-256 checksum matches), then sign:
   ```sh
   ltr-wallet-cli --network regtest --walletdir ~/b-multisig sign <PSLT base64>
   ```
   `sign` first prints what the PSLT really pays, judged by the signer's own setup, and asks y/N. It signs an
   input only when the spent output is one of its setup's policies, whatever the PSLT's policy record says.
   It counts an output as change only when it pays one of its setup's policies, and **refuses a PSLT that
   labels any other output as change, with no override**. It refuses a fee rate above 1,000 units/vB or,
   when something leaves the wallet, a fee larger than that amount, unless `--allow-high-fee`. Read the addresses on the
   signer's own screen, in full, never on the coordinator's.
3. The signed PSLT goes back as frames (`frames encode`).
4. **Coordinator:** combine two signed copies and broadcast:
   ```sh
   ltr-wallet-cli --network regtest call combinepslt '["<A's PSLT>", "<B's PSLT>"]'
   ltr-wallet-cli --network regtest call finalizepslt <combined PSLT>
   ```
   Signers can also sign one after the other on the same copy; combining fills each empty signature slot
   from the other copy, and finalizing keeps the first two signatures.

### What the PSLT carries (version 2)
`"pslt" 0xFF`, version 2, the genesis hash (a signer refuses another network's), the transaction, each
input's spent output (amount and lock, which every signature commits to, [SIG-1], so the fee shown is
sound), a key hint per input (never trusted), a role per output (never trusted), then records. Input record
type 1 is the P2PQMS policy the input spends; it must hash to the spent program. A multisig input's partial
signatures travel in its witness, `[policy, s_1, s_2, s_3]`, with empty items for keys that have not signed.
Records of types a reader does not know are kept and written back unchanged, so a later revision can add
fields without breaking today's signers. Version 1 (no records) is still read.

### How many frames
Computed from the sizes in SPEC, not measured: a 2-of-3 policy is 5,858 bytes (2 + 3 × 1,952), carried in
the input's record; each ML-DSA-65 signature is 3,309 bytes; a signed input also carries the policy in its
witness. So one input is about 6 KB unsigned and about 18 KB with two signatures, plus about a hundred
bytes per output. At the default 300 bytes per frame that is about 20 frames out to a signer and about 60
back; `--frame-bytes` (up to 2,500) makes fewer, denser frames that cameras read less easily. Spend fewer,
larger coins from cold storage to keep PSLTs short.

## Recovery cards
Each cosigner's words are its share. `getrecoverycard` prints a card ([WAL-9]) for a **single-key** wallet
only: the network, the mnemonic scheme (BIP39 English, 24 words), the derivation pattern, the wallet file
version, the software, the dates and a self-test address (the receive address at index 0 of account 0); it
never prints the words, but has numbered blanks to write them by hand. The same words give the cosigner's
account-1 multisig keys. So, per cosigner:
- a recovery card of the cosigner's single-key wallet, with the words written on it by hand.
  `getrecoverycard` needs a running `ltr-walletd`, which needs a node, so no command prints the air-gapped
  cosigner's card: write the same fields by hand, without the self-test address, and rely on the recovery
  rehearsal below to show that the words are right. Never type an air-gapped cosigner's words on an online
  machine to get the address;
- **the setup record**: "2-of-3, order A, B, C, network …, account 1", and a copy of all three bundles (or
  their SHA-256 sums plus where the bundles are kept). Without the three public key sets in order, the
  addresses cannot be recomputed, even by two cosigners who still have their words. The coordinator's
  `exportmultisigsetup` gives all of it as one file, the setup file: the threshold, the bundles in their order and
  the fingerprint they are checked against. Save it again after every key batch;
- a passphrase, if any, kept apart from the words.

A multisig wallet has no self-test address and no restore test (`testrestore` refuses it). Rehearse a
recovery instead: from two cosigners' words and the three bundles, build the multisig wallets on fresh
machines (`create-multisig`, or `create-multisig --setup <setup file>`, which refuses a file whose keys do not give
its fingerprint), and spend a small test coin to a new address with them.

**Running out of addresses.** Each multisig wallet holds the keys exported to it (1,000 per chain by
default) and `getwalletinfo` warns below 100. Export more from every cosigner (`exportmultisigkeys` with
`start`, or `export-watch --multisig --start <n>`), check the sums again, and add them in the same order to
every multisig wallet: `importmultisigkeys` on the coordinator; on a signer, a new `create-multisig` from
the larger bundles in a new wallet directory (or `importmultisigkeys`, unlocked, if it runs `ltr-walletd`).
Either way a cosigner's wallet checks the new keys in its own place against its words, as at setup. A
cosigner's multisig wallet exports its own next batch itself (`exportmultisigkeys` with `start`, unlocked), so
the air-gapped cosigner exports its share offline from the wallet it signs with. Every wallet's `setup_id`
changes with the new batch: `importmultisigkeys` with `dry_run: true` gives the new one before it is written.
Compare it, and give it to the call that writes (`setup_id`), which refuses any other setup.

## Hash-based and hybrid keys: not available
SLH-DSA (version 0x03) and hybrid ML-DSA + SLH-DSA (version 0x04) outputs are specified ([LOCK-6], [LOCK-7],
ADR 0016) and **active on regtest only**. On main and the devnet they are reserved versions: valid and
**anyone-can-spend** by consensus ([LOCK-5]), so coins sent to them there could be taken by anyone. No wallet
creates them on any network: wallet accounts, addresses ([ADDR-1] has none for them) and PSLT records are not
built, and P2PQMS policies hold ML-DSA-65 keys only. Whether they activate at genesis or by a later soft fork
is not decided. Until then, every custody setup rests on ML-DSA-65 alone.

If ML-DSA were ever broken, the dormant rescue rule (ADR 0015, `docs/lips/draft-rescue.md`) would let holders
prove ownership with a value only their seed gives, also for multisig keys. That works only for keys
derived as [WAL-2] says, which every key of this setup is: never import a key made any other way into a
custody wallet. Until a rescue or hash-based outputs are active, keep public keys unexposed where you can:
an address reveals its keys only when spent from, so do not reuse addresses (the wallet hands out a new one
per payment), and do not sign messages ([WAL-11]) with custody keys.

## Checklist
1. Three cosigners in three places; one air-gapped; one held by another person or institution.
2. Bundles compared by SHA-256 over a second channel, and checked again by SHA-256 on B when they arrive.
3. Every deposit address confirmed before it is shared, each time, not once: offline on B
   (`check-address --index`: `mine: true` at the coordinator's index, the same `setup_id`), or on the second
   coordinator (`validateaddress`: `mine: true`).
4. Words typed without echo and piped in, never saved to a file.
5. Every payment read in full on each signer's own screen.
6. Per cosigner: words on a card, passphrase apart, the setup record and the bundles in more than one place.
7. A recovery rehearsed with two cosigners on fresh machines, and repeated after any change.
8. Key batches extended before `getwalletinfo` warns, in every multisig wallet, and the `setup_id`s compared
   again.
9. No SLH-DSA or hybrid outputs outside regtest.
