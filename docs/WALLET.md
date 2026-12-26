# Wallet: `ltr-walletd` and `ltr-wallet-cli`

The wallet follows SPEC §9 ([WAL-1]..[WAL-5]) and ADR 0008. Lattice keys have no public
derivation, so every derivation step is hardened and a watch-only wallet needs the exported
public keys themselves.

## Programs
| Program | Role |
|---|---|
| `ltr-walletd` | wallet service: one wallet directory, follows a node over JSON-RPC, serves the wallet API on loopback |
| `ltr-wallet-cli call …` | client for that API |
| `ltr-wallet-cli create/restore/export-watch/sign/decode/finalize` | works on a wallet directory directly, without a node: use it on an offline signer |
| `ltr-wallet-cli message sign/verify`, `health`, `events`, `export-transactions` | message signatures (sign through the service; verify offline), the health check, wallet events and the CSV history |
| `ltr-wallet-cli rescue-drill` | prints the draft rescue rule's data for one coin, on regtest or testnet only, offline (see "Rescue drill") |
| `ltr-wallet-cli addresses`, `check-address` | offline, from the wallet directory: the addresses a wallet or multisig setup hands out at given indices, and whether an address is one of them (see "Addresses offline") |
| `ltr-wallet-cli rescan --gap N` | through the service: look further for payments after a restore (see "The address window") |

## Files
`<walletdir>` defaults to `~/.lataris/<network>/wallet` (the public test network, called testnet in every
user interface and accepted as `--network testnet`, keeps its identifier there: `~/.lataris/devnet/wallet`).
The directory is mode 0700 and `wallet.ltw`, `wallet.redb` (and `wallet.redb.new` while it exists) mode 0600.
New ones are made that way; when a wallet opens (`ltr-walletd` at start, or `ltr-wallet-cli`), a wider mode on
the directory or one of these files (a copy restored from a backup, a directory made by hand or by an older
release) is narrowed to these, and the service logs once which ones it changed. On Windows the directory,
`wallet.ltw` and `wallet.redb` get an owner-only ACL instead (protected, one entry: full access for this
user), `wallet.redb` from the moment it is made, and any of them without it gets it when the wallet opens.
`wallet.ltw` is always written through a new temporary file (`wallet.tmp`, created exclusively with mode
0600): a file or symbolic link left at that name is removed, never followed or reused.

| File | Contents | Secret? |
|---|---|---|
| `wallet.ltw` | mnemonic and BIP39 passphrase, encrypted: Argon2id (64 MiB, t=3) + XChaCha20-Poly1305, mode 0600 [WAL-3]. On main a file with weaker parameters than 19 MiB and 2 passes is refused when unlocked (see "Weak key-derivation parameters") | yes, encrypted |
| `wallet.redb` | public keys (key pool), wallet transactions, synced block hashes, labels, wallet events (reorganisations, the newest 1,000) and when the recovery words were last checked | no (but private: it reveals your addresses). Optionally encrypted under the wallet password ([WAL-13], see "Encrypted wallet database") |
| `wallet.redb.new` | only while the database is being encrypted, decrypted or given a new password; renamed over `wallet.redb` when complete, removed if a migration stopped before that. Also a new wallet's database until its last step (see "A creation cut short") | as `wallet.redb` |
| `multisig-keys.ltw` | only between `createmultisigkeys` and the shared wallet made from it: this device's cosigner words, encrypted as `wallet.ltw` is (`kind` `multisig-keys`), mode 0600; removed once the shared wallet holds them, or when that wallet next opens (see "Shared wallets") | yes |
| `multisig-keys.json` | beside `multisig-keys.ltw`: how many keys per chain its bundle has, and whether its words were checked since they were shown | no |
| `multisig-keys-<time>.ltw`, `multisig-keys-<time>.json` | cosigner keys set aside with `discardmultisigkeys`, sealed as they were, mode 0600, and what was known of them; the wallet never opens or removes them. Both renamed back to `multisig-keys.ltw` and `multisig-keys.json`, with no wallet in the directory, the keys wait again as they did. Without the `.json` their words count as unchecked | yes (`.ltw`) |
| `wallet-removed-<time>.redb`, `wallet-removed-<time>.ltw` | a shared wallet taken away with `discardmultisigwallet`, as it was; the wallet never opens or removes them. Both renamed back to `wallet.redb` and `wallet.ltw`, with no other wallet in the directory, it is the wallet again | the `.ltw` yes; the `.redb` as `wallet.redb` was |
| `.cookie` | API credentials, created on start, removed on stop, mode 0600 | yes |
| `.lock` | held while `ltr-walletd` runs; a second instance refuses to start | no |
| `webhook.secret` | the invoice webhooks' signing key (64 hex characters), made on first use, mode 0600 (see "Webhooks") | yes |
| `pay.key` | the pay page's link-signing key (64 hex characters), made on first start of `--pay-bind` (or the file `--pay-key-file` names), mode 0600 (see [PAY.md](PAY.md)) | yes |
| `pay/links.json` | the pay page's records: each shop reference's invoice number, address and page token, kept until 30 days after its links expire | no, but the tokens open the invoices' pages |
| `webhooks/` | `state.json` (what was last reported per invoice: status and amounts), `outbox/` (events not delivered yet, one file each), `failed/` (events given up on, the newest 1,000) | no, and not encrypted with the database ([WAL-13]): each event in `outbox/` and `failed/` holds the invoice as `getinvoice` shows it, its address, payment link, label, message, amounts and txids included |

Back up the **24 words** (and the passphrase if you set one). `wallet.redb` can always be rebuilt
by a restore, which rescans from block 0.

### A creation cut short
A new wallet, made, restored, shared or watch-only, is written in three steps: its complete database as
`wallet.redb.new`, then `wallet.ltw`, then the rename of the database to `wallet.redb`. After a crash or a power
cut:

| Found in the directory | What happens |
|---|---|
| `wallet.redb.new` without `wallet.ltw` | there is no wallet, and no words were kept: make or restore it again. The leftover is removed then |
| both | the wallet is finished when the service starts or the wallet is opened (one warning in the log). If its recovery words were not shown yet, `revealmnemonic` shows them. The database records which `wallet.ltw` it was made with, and never joins another |
| `wallet.ltw` without a database, or beside an empty `wallet.redb` (releases before this order; or `wallet.redb` was removed) | the service starts without a wallet and says so in its log. Restoring the wallet with the same words, passphrase and password finishes it beside the file that is there; anything else is refused with `wallet_unfinished`. To make another wallet, move `wallet.ltw` to another folder first and keep it |

A `wallet.ltw` that holds something is never removed or written over by a creation.

## Security model
- Keys never leave `ltr-walletd`. The encrypted secrets are decrypted only by `unlock`. They are
  forgotten on `lock`, at the instant the timeout passes (default 600 s; a timer in the service locks
  the wallet then and wipes the keys from memory, whether or not a request comes), and on exit. A wallet
  created or restored over the API starts **locked**.
- A new wallet password (`createwallet`, `createmultisig`, `changepassword`, and the CLI's `create`,
  `restore` and `create-multisig`) has at least 10 characters, on every network; a shorter one is refused
  with "Use at least 10 characters.", as on the web wallet's form. Existing wallets keep their password.
- Wrong passwords are limited per wallet: see "Password attempts".
- The API binds to 127.0.0.1 and requires the cookie. A failed login waits 250 ms and is answered with a
  plain 401 (never a `WWW-Authenticate` challenge, so a browser offers no password dialog). Every
  `POST /` must be sent as `Content-Type: application/json` (415 otherwise), and one carrying an `Origin`
  of another site, or `Sec-Fetch-Site: cross-site` or `same-site`, is refused (403): a web page cannot
  send it. `ltr-wallet-cli` and the SDKs send JSON and neither header. Binding elsewhere needs
  `--allow-nonloopback-rpc`; don't.
- The service checks that the node is on the same network before it starts. Every PSLT commits to
  the genesis hash, so a signer for another network refuses it.
- While locked, the wallet still follows the chain using its pool of pre-derived public keys
  (100 per chain ahead of the last used one, or the wider window a rescan asked for). If payments
  to addresses beyond the pool (more than 20 past the last used; with a wider window kept, a
  payment to an address this wallet never handed out needs the whole window past it) are
  possible, `getwalletinfo` shows `gap_exceeded`. Unlocking then extends the pool and rescans
  [WAL-5].
- `wallet.redb` is plaintext unless you ask for it to be encrypted: anyone who can read it learns your addresses,
  history and labels (not your keys). See "Encrypted wallet database".
- `wallet.redb` is written without the password, so whoever can write it could put an address of theirs where
  the wallet keeps its own. The wallet checks the database against its recovery words whenever it has them: at
  every unlock it derives again every key, savings key and (multisig) its own keys of the setup read from the
  database since it was opened, and a database without the first receive key, or with any key the words do
  not derive, refuses the unlock and names the addresses (an address among them handed out while the wallet
  was locked may pay someone else: do not use it, restore from the words into a new directory). Unlocked, it
  checks each address and change lock again before handing it out, and a PSLT's outputs before signing
  (`decodepslt` shows `verified: true` then). `wallet.ltw` records whether the database is encrypted and the
  wallet's kind (`hd` or `multisig`), under the password: an unencrypted database where the file says
  encrypted, or a database of another kind, is refused at unlock, and a database that says the wallet holds
  no keys (watch-only, or a multisig coordinator) beside a `wallet.ltw` is refused when it opens. Files from
  earlier releases get both records at the next unlock. An encrypted database reads only its version,
  network, kind and key header from its plaintext table; any other plaintext record is ignored.
- A signer counts as its own exactly the PSLT inputs it signs: those whose key its recovery words derive,
  from its key pool or, past it, at the PSLT's key hint (a coin of an address a watch-only copy handed out
  further on). What leaves the wallet and the fee checks include them. Every input is sized from the lock it
  spends; a multisig input whose policy the PSLT does not carry cannot be sized and is refused unless a high
  fee is allowed explicitly. `ltr-wallet-cli sign` asks for the password before it shows the review.
- `ltr-wallet-cli` never takes the password as an argument (other users can read command lines). It reads
  `--password-file`, else `LTR_WALLET_PASSWORD`, else, when standard input or standard error is a terminal,
  asks on the terminal (`/dev/tty`) with echo off (twice for a new wallet), so `restore < words.txt` still
  asks. Without any of them and without a terminal it stops with an error. Ctrl-C at the prompt ends the
  program before it can turn echo back on; bash and zsh restore the terminal themselves (otherwise run
  `stty sane`). `ltr-wallet-cli changepassword` reads the new password the same way (`--new-password-file`,
  else `LTR_WALLET_NEW_PASSWORD`, else asked twice), or both from standard input with `--stdin` (current, then
  new, one per line); `--offline` changes it on the wallet directory instead of through the service. `call`
  with a password among its arguments warns.
- `ltr-walletd` takes the node's RPC password and the webhook URL (which can carry a token) from a file:
  `--node-rpcpassword-file <path>` (`LTR_NODE_RPCPASSWORD_FILE`) and `--webhook-url-file <path>`
  (`LTR_WALLET_WEBHOOK_URL_FILE`), the first line of a file only you can read; or from `LTR_NODE_RPCPASSWORD`
  and `LTR_WALLET_WEBHOOK_URL`. `--node-rpcpassword` and `--webhook-url` still work, with a warning in the log:
  any user of the machine can read a command line.
- `--pay-bind <addr:port>` (`LTR_WALLET_PAY_BIND`, off by default) opens a second listener for customers, the
  pay page ([PAY.md](PAY.md)): its own router, no JSON-RPC method, session or cookie; it makes an invoice only
  for a link signed with the pay key and shows one invoice to the holder of its page token. Run it in front of
  a watch-only wallet, behind a reverse proxy with TLS.
- Every request to the API is checked for its credentials before its body is read: a request without them
  costs the service its headers only. A sign-in (`POST /api/session`) body is at most 1 KiB.

### Password attempts
Every method that checks the wallet password counts wrong ones in one count per wallet, whether it comes from
the command line or a browser: `unlock`, `changepassword`, `revealmnemonic`, `checkrecoverywords`,
`splitrecoverywords`, `checkrecoverysheets`, `encryptwalletdb` and `decryptwalletdb`. Three wrong passwords in a row cost only the key derivation. After the
third, each try waits: the next one may come 1 s later, then 2 s, 4 s, 8 s and so on up to 60 s between tries.
A try made sooner is refused with error -52, "too many attempts, try again in N s", without the password being
looked at (a right password is refused too until the wait has passed). A right password starts the count
again. Password checks run one at a time, so requests sent in parallel get no more tries than requests sent
one after another; a browser cannot batch them either (see "The web wallet"). Each wrong password is logged
with the method and the count, never the password or words.

The count is kept in memory: restarting the service (which needs the cookie or the account it runs under)
starts it again. The Android app, whose process anyone holding the phone can end (a force-stop), keeps it in its
private storage instead (`wallet/<network>.attempts`): each try is written there before its key derivation
runs, and when the app starts again the wait starts again in full, so neither a restart nor a clock moved
forward shortens it. `ltr-wallet-cli`'s offline commands (`sign`, `decode`, `export-watch`, `rescue-drill`) read
`wallet.ltw` themselves and are not counted: whoever can read the file can guess against it without the
service, at the cost of the key derivation ([WAL-3]).

The Android app's optional biometric unlock ([ANDROID.md](ANDROID.md), "Biometric unlock") keeps the wallet password
sealed by a Keystore key that only a strong fingerprint or face opens, and gives the opened password to the same
`unlock`: it goes through this count like a typed password, waits when the count says wait, and clears it only when the
wallet unlocked. Turning it on checks the password through the count first. It turns itself off (the sealed password
deleted) when `wallet.ltw` changes in any way (a new password, a restore, a replacement) or goes, and asks for the
password again after 5 failed biometric attempts or 72 hours.

### Weak key-derivation parameters
`wallet.ltw` names its own Argon2id parameters, and an attacker who steals the file needs only as much work
as they say. On main and on testnet (identifier `devnet`), a file below `m = 19,456 KiB` (19 MiB) or `t = 2`
is refused when the password is used (unlock, `changepassword`, `revealmnemonic`), before any key derivation,
with an error that says so. Such a file was not written by this wallet (it writes 64 MiB, t=3) unless by a
test or an old tool. If it is your own: start `ltr-walletd` (or run `ltr-wallet-cli`) once with
`--allow-weak-kdf`, then `changepassword`, which writes the file again with the defaults. Regtest wallets are
not checked, so tests can use small parameters.

### Encrypted wallet database
Off by default; a wallet that never asks for it works exactly as before. Turn it on when you create a wallet
(`createwallet` or `createmultisig` with `"encrypt_db": true`) or later with `encryptwalletdb <password>`; turn
it off with `decryptwalletdb <password>`. Only a wallet with a password (HD, or a cosigner's multisig wallet)
can: a watch-only wallet or a coordinator has none, and is refused. SPEC [WAL-13] has the format.

- **The key.** Argon2id over the wallet password, with the same cost as `wallet.ltw` (64 MiB, t=3) and a salt of
  its own, gives a 32-byte key; two keys derived from it seal and name the records (XChaCha20-Poly1305). The
  database keeps the salt, the cost and a check value (a fixed text sealed under the key), never the key.
  Unlocking runs Argon2id twice (once for `wallet.ltw`, once for the database), so it takes about twice as long.
- **What stays readable without the password**: the network, the wallet kind (HD, multisig), the format version,
  the key header, the synced block hashes by height (public chain data, which show the wallet's birth height and
  how far it has synced), how many records there are and each record's size rounded up to 256 bytes (so roughly
  how many keys and transactions). Everything else is sealed: addresses and public keys, transactions,
  labels, frozen coins, invoices, cursors, wallet events, multisig setup, savings keys.
- **While locked** the wallet keeps nothing of the database in memory. `getwalletinfo` answers (with
  `encrypted_db` and `db_locked` true and every count zero), and so do `unlock`, `lock`, `changepassword`,
  `revealmnemonic`, `decryptwalletdb`, `help` and `stop`; every other method is refused with -13 ("the wallet
  database is encrypted and the wallet is locked"). The web wallet has no screen for this yet: its pages get the
  same refusal and show it as a load error until you unlock (not tried in a browser). Locking, or the unlock timeout passing (600 s by default, 300 s from a browser), forgets everything
  read from the database again.
- **Sync waits.** A locked encrypted wallet does not follow the chain: each sync stops at once with that error
  (shown as `sync_error`), without asking the node anything, and invoice webhooks pause with it. After an unlock
  the wallet catches up from the last block it recorded; the node keeps the blocks, so nothing is buffered or
  lost. A payment that arrives while the wallet is locked shows up after the next unlock.
- **Crash safety.** Encrypting, decrypting and a new password each write a complete new database
  (`wallet.redb.new`), then rename it over `wallet.redb`. A crash before the rename leaves the old database, and
  the leftover copy is removed the next time the wallet opens (plaintext) or unlocks (encrypted). A password change
  writes the new database, then the new `wallet.ltw`, then renames: if it stops between the two, the next unlock
  with the new password finishes the rename; the old password still opens both files if it stopped earlier.
- **What it does not protect.** Your keys are already in `wallet.ltw`; this protects your privacy, not your
  coins. A wallet migrated from plaintext leaves the old file's bytes on the disk until they are overwritten
  (the old file is deleted, not wiped; on an SSD that cannot be forced). Anyone who can run code as your user
  while the wallet is unlocked can read it, as with the keys. `webhooks/` is not encrypted: each event waiting
  in `webhooks/outbox/` or given up on in `webhooks/failed/` holds the invoice as `getinvoice` shows it (address,
  payment link, label, message, amounts, txids), and `state.json` each invoice's last reported status and
  amounts. A delivered event is deleted; one given up on stays (the newest 1,000) until you delete it, which is
  safe: nothing reads `failed/` again. The event is kept as it was made because every retry sends the same
  signed body, which reports the invoice as it stood when the change was found (see "Webhooks"). `ltr-wallet-cli`'s offline commands open an encrypted wallet sealed: `sign` unlocks it with the
  password before it shows what the PSLT pays (sealed, every output would look external and the change like
  tampering), and locks it again; `decode` does the same when a password is at hand (`LTR_WALLET_PASSWORD`,
  `--password-file` or a terminal), and otherwise decodes without matching outputs and says why. The other
  offline commands were not tried on one and answer as for a locked wallet at best. A cosigner's multisig
  wallet counts as one with a password while sealed, so `changepassword` and `revealmnemonic` work on it as
  on an HD wallet.
- **Key copies in memory.** The sealing key lives in one cipher per unlock, which wipes it when the wallet
  locks (the `zeroize` feature of `chacha20poly1305`, also used for `wallet.ltw`). Copies the allocator or
  the operating system made elsewhere (swap, a core dump) are not covered; nothing was measured.
- **Tests**: `crates/ltr-wallet/tests/dbcrypt.rs` (a restart, a wrong password, the file read byte by byte and
  through redb with no address, public key, txid or label in it, a plaintext wallet migrated both ways, sync
  waiting and catching up, both crash points of a password change, watch-only refused), `dbseal` unit tests (rows
  bound to their id, tampering, the header, the cipher wiping its key), and the `walletd` process tests
  `an_encrypted_wallet_database_through_the_service` (also offline `decode` and `sign` on it) and
  `turning_webhooks_on_for_a_locked_encrypted_wallet_reports_no_history`. The dbcrypt tests also cover a
  label import that clears and then sets one address, and a sealed cosigner wallet's password change.

## Chain following
A sync thread runs whenever the node reports a change. A second thread follows the node's event stream
(`GET /events`, server-sent events: a block connected or disconnected, a transaction in the mempool) and wakes
it at once. The sync also runs after a send, and every `--poll-ms` (default 30,000 ms) as a fallback. If the
stream drops (the node restarts), the wallet reconnects every second and syncs each time it does. Each sync:
1. If the wallet's last block is no longer on the node's active chain, it walks back to the fork
   and rolls back. Transactions in rolled-back blocks become pending. If any of the rolled-back blocks held a
   wallet transaction, the wallet records a reorganisation event (see "Reorganisation notices").
2. It applies new blocks one at a time, never holding the wallet lock during node calls.
3. It reads the mempool. Pending transactions the node no longer has become **dropped**
   (replaced, double-spent, or invalid after a reorganisation); they come back if they reappear.
4. It offers the node this wallet's own payments again that a reorganisation took out of a block and that the
   node does not have, with the received payments they spend. A payment names the tip it was made at as its lock
   time, so after a deep reorganisation no node takes it back until the new chain is as high: until then it stays
   **pending**, its coins are not used for another payment, and nobody needs to pay it again. Offered once, it is
   dropped if the node refuses it. A payment whose coin is gone or was spent otherwise is dropped at once. The
   wallet in the browser does not do this: there such a payment is shown as dropped.

Balances are computed from the transactions, so they are exact after any reorganisation. The
tests check this against a fresh restore of the same mnemonic.

### The address window ([WAL-5])
A wallet keeps a window of derived, unused addresses past the highest index used or handed out on each
chain (receive and change). SPEC [WAL-5] asks for at least 20; `ltr-walletd` and `ltr-wallet-cli` keep
100 (the key pool's lookahead). A wallet restored from its words finds every payment within that window
past the last paid address, and each payment it finds moves the window on. A payment further out is not
found, and the balance looks too low: that happens when the old wallet handed out more addresses in a row
than the window and nobody paid them (many unpaid payment requests or deposit addresses), or another
program on the same words handed out addresses.

`getwalletinfo` says when that is so for the addresses this wallet handed out: `restore_gap` is `null` while a plain
restore finds a payment to each of them, and otherwise the window to rescan with after a restore, in full hundreds and at
most 5,000, the widest a rescan takes (the service also logs it once; what to do when more is needed is in
[PAY.md, "If the server is lost"](PAY.md)). Note it with the words. A restore reads the chain from its start and looks
past the highest address it has found paid by then, so the number follows the order in which payments came into blocks:
an address far along that was paid before the ones in front of it still needs the window that reaches it.

To look further, rescan with a wider window: `rescan` with `gap` (`ltr-wallet-cli rescan --gap 1000`;
the web wallet: Settings, "Look further for payments"). The wallet derives the keys of `gap` unused
addresses past the highest used or handed-out index on each chain, keeps that window, and scans the chain
again from its birth height. `getwalletinfo` shows `gap_window` (the window kept now), `gap_window_set`
(the one a rescan asked for, or null) and `gap_window_max`; synced_height climbs from the birth height to
`node_height` while it scans (the web page shows this as progress, then "Done"), and `rescanning` is true
until it is done.

- **Kept.** The window is stored in `wallet.redb`: the key pool keeps topping up to it after a restart,
  and a later, smaller `gap` does not shrink it. A `gap` at or below the window already kept (100 in
  `ltr-walletd`) only rescans: nothing is stored, and `gap_window_set` stays as it was.
- **No address while it scans.** From the rescan until the scan reaches the node's tip (with the node
  out of its initial block download), the wallet hands out no address: `getnewaddress`,
  `getreceiveaddress`, `createinvoice` and the Receive and Requests pages are refused (-8) with a message
  saying so, and `getwalletinfo` shows `rescanning: true`. The point of a wider scan is to find payments
  to addresses the wallet has not seen used, and those are the next ones it would hand out: an invoice
  made on one while the scan is still climbing would later be credited with the old payment. This holds
  for every rescan (a plain one, and the one an unlock starts after `gap_exceeded`) and for a new
  watch-only or multisig wallet until its first scan is done (its keys may have been used before: a lost
  server set up again, a copy of a wallet with a history), survives a restart,
  and a scan cut short by `gap_exceeded` on a locked HD wallet keeps it until an unlock and the rescan
  that follows.
- **Bounded: 20 to 5,000.** Each address in the window is a key the wallet derives and keeps, on both
  chains: one ML-DSA-65 key generation each, 440 µs on the benchmark machine (`docs/BENCHMARKS.md`; not
  measured again for this). A gap of 5,000 is about 10,000 key generations, some 4.4 s there (longer on a
  slower machine), during which the service answers nothing else, and about 20 MB of public keys kept in
  `wallet.redb` and in memory. The bound is a judgement of that cost, not a measured limit: a gap of
  unpaid addresses wider than that points to something other than a restore window.
- **Unlocked.** An HD wallet must be unlocked (-13 otherwise), and should stay unlocked while it scans, so
  it can derive keys past a payment it finds. `ltr-wallet-cli rescan` asks for the password when the wallet
  is locked (as every command does: never from the command line) and unlocks it for 300 seconds; the web
  page unlocks it for five minutes and locks it again when the scan is done. If the wallet locks before the
  scan ends and the scan finds a payment to an address this wallet never handed out without the whole
  window of keys past it, `getwalletinfo` shows `gap_exceeded`: unlock, and it extends the pool and scans
  again.
- **Refused** (-8, nothing changed): a watch-only wallet, which cannot derive keys (export more keys from
  the signing wallet, `importwatchkeys` them, then `rescan`), and a multisig wallet whose setup has fewer
  keys than the window needs (export more from every cosigner and `importmultisigkeys` them in setup
  order).
- After the scan the wallet hands out addresses only past every paid one it found ([WAL-8]: an address
  with history is never handed out again). Invoices made before the rescan keep their addresses: a payment
  the scan finds to one of them counts towards it, as any payment to an invoice's address does. Savings keys ([WAL-12]) keep their own window of 5 per kind and
  chain; this rescan does not widen it.

Tested (`crates/ltr-wallet/tests/address_window.rs`): with the [WAL-5] minimum of 20, a payment 50
addresses past the last paid one is missed by a restore and found after `gap` 60; with the default of
100, a payment 150 past is missed and found after `gap` 160; the window survives a restart; a gap the
lookahead covers is not stored; no address or invoice is handed out while a rescan (wider or plain)
climbs, across a restart, and the first one after it is past the payment it found; a locked scan
asks for an unlock rather than scan a narrower window; the bounds, a locked wallet, a watch-only wallet
and a multisig setup with too few keys are refused. `tests/walletd.rs` checks the method, the CLI and
the web session's access to it (a plain rescan refused to a browser, locked or not).

## API
JSON-RPC 2.0 at `http://127.0.0.1:<port>/` (port: main 47334, testnet 47434, regtest 47534, the
node's RPC port plus two), sent as `Content-Type: application/json`. Batches are supported here (not on the
browser's `/api/rpc`). Params may be **positional or named**.
Amounts in params are decimal strings of coins (`"1.5"`) or whole numbers, never floats.
Results give every amount twice: `"amount": "1.50000000"` and `"amount_units": 150000000`.

| Method | Params | Result |
|---|---|---|
| `getwalletinfo` | | `loaded`, `network`, `kind` (hd/watchonly/multisig), `multisig` (a shared wallet's setup as `createmultisig` describes it, with `keys_left` per chain before a later batch is needed, `signs`: this wallet holds a cosigner's words, and `setup_saved`: a person said that they saved the setup file of the setup as it is now), `locked`, `unlocked_for`, `synced_height`, `birth_height`, `keypool`, `next_index`, `txcount`, `gap_exceeded`, `restore_scanning` (a wallet restored from its words that has not finished its first scan: it hands out no address yet; see "After a restore"), `rescanning` (a rescan has not reached the node's tip yet: no address is handed out; see "The address window"), `restore_gap` (the window a restore from the words would need now, at most 5,000, or `null` while its own 100 are enough, and always in a shared wallet, which watches every address of its setup; see "The address window"), `pre_restore_receive_end` (in a restored wallet, receive indexes below it are from before the restore; `null` otherwise), `words_unchecked` (a wallet made from the web wallet's page, a cosigner's shared wallet included, whose recovery words have never been checked; the page holds every route on finishing that, and only then may a browser session see the words again, R-11), `encrypted_db`, `db_locked` (encrypted and locked: the other numbers are zero, not the wallet's; see "Encrypted wallet database"), `keys_left` (unused keys per chain), `warnings` (a watch-only wallet with fewer than 100 unused keys on a chain: where to export more from), `node_height` (the node's tip at the last sync), `at_network_tip` (whether the node stood at the network's tip when the last successful sync began: [PAY.md](PAY.md), "A node that is catching up"; `null` when that is not known: before the first sync, and in the wallet that runs in the browser), `sync_error`, `balances`, `request_ids: true` (`send`, `sendmany`, `sendall` and `sendstamp` keep a `request_id`; see "Paying once"; also without a wallet); without a wallet, `multisig_keys_pending` (this device's cosigner keys wait for their shared wallet), `multisig_keys_count` (the keys per chain of their bundle) and `multisig_keys_unchecked` (their words were never checked), and `wallet_dir`, the wallet directory (for a command run beside the service) |
| `createwallet` | `password`, `mnemonic`? (or `shares`: split recovery words, a list of sheets; positionally a list in place of the words), `passphrase`?, `birth_height`?, `encrypt_db`? (default false) | new: `mnemonic` (shown once), `birth_height` = the node's tip as known without waiting (on the light client the last scanned height, 0 while there is none); restore: `restored: true`, scans from 0, and hands out no address until that scan reaches the node's tip with the node out of its initial block download, then none from before the restore (see "After a restore"). Refused while cosigner keys wait in the directory (`multisig_keys_exist`; `createwatchonly` too): one directory holds one wallet, and theirs is not made yet |
| `createwatchonly` | `keys` (a bundle from `exportwatchkeys` or `export-watch`, or the `LTRW/` frames of an offline signer's watch-only export, [SIGNER.md](SIGNER.md) section 11), `birth_height`? | number of keys |
| `createmultisigkeys` | `password`, `count`? (default and at most 1,000), `frame_bytes`? | only where no wallet is loaded: this device's own cosigner keys, before its shared wallet exists. New recovery words, sealed under `password` in `multisig-keys.ltw` in the wallet directory (the wallet file's format, [WAL-3]); `mnemonic` (shown once), `key_id`, `bundle` (its multisig keys `0..count` on each chain, the file to hand to the other cosigners) and, with `frame_bytes`, `frames` (`LTRW/…`). The answer is made before the words are sealed: a call refused (frames that cannot carry the bundle) leaves no file. Refused while keys made earlier wait for their wallet (`multisig_keys_exist`). See "Shared wallets" |
| `discardmultisigkeys` | | only where no wallet is loaded and cosigner keys wait (`no_multisig_keys`): sets them aside, so that new keys or another wallet can be made. `kept_as`: the name their file keeps in the wallet directory, still sealed under its password |
| `discardmultisigwallet` | `password`, `setup_id` | take away a shared wallet made from a wrong setup, named by all 40 digits of its fingerprint: only a cosigner's (`not_multisig`), only while no payment ever reached it (`wallet_has_history`), and only once its scan is done and it is at the tip of a node that has caught up with the network (`wallet_not_synced`). Its cosigner keys then wait again as before it was made (the same words, password and key file; words never checked are still unchecked), and no wallet is loaded. Nothing is deleted: `kept_as` is the name its database keeps in the wallet directory, with its `.ltw` beside it |
| `createmultisig` | `threshold`, `cosigners` (each cosigner's bundle: a bundle file, or its `LTRW/` frames; in the order every cosigner uses, or in any order with `by_key_id`), `password`?, `mnemonic`? (or `shares`: split recovery words, a list of sheets), `passphrase`?, `birth_height`?, `encrypt_db`? (default false; a cosigner's wallet only), `own_keys`? (this device's keys from `createmultisigkeys`, with their `password`), `dry_run`?, `setup_id`?, `by_key_id`?, `restore`? | only where no wallet is loaded. With `own_keys` or `mnemonic` (and `password`), this cosigner's wallet, which signs its share; with neither, a coordinator that watches and builds (SPEC [WAL-7]). The answer describes the setup: `threshold`, `cosigners` (how many), `own_slot`, `setup_id` (the fingerprint, computed by the service), `keys` (`receive`, `change`: indexes every cosigner has a key for), `cosigner_keys` (each `slot`, `key_id`, `keys`, `own`), `first_address`, `birth_height`. `dry_run`: every check and the same answer (with `dry_run: true`), nothing written. `setup_id`: refused unless the setup's fingerprint is that one, all 40 digits (`setup_id_mismatch`, with `setup_id` and `expected`; `setup_id_length` for any other number of digits, with `digits` and `needed`); from a browser session the wallet is written only with it (`setup_id_needed`). `by_key_id`: the cosigners take the order of their `key_id`s, so the same bundles make the same setup on every device; without it, the order given (a setup file's). `restore`: a wallet that was used before: it hands out no address until its scan reaches the node's tip, then none from before the restore, as a restored single-key wallet does (words from a browser session are always a restore). A wallet made from `own_keys` removes their file |
| `importwatchkeys` | `keys` (a bundle, or the `LTRW/` frames of a watch-only export) | `added`, `keys_left`: adds a later export to a watch-only wallet; keys it has are skipped |
| `encodewatchframes` | `count`? (keys per chain, 1 to 265, default 100), `start`? (default 0), `frame_bytes`? (1 to 2,500, default 1,000) | `frames` (`LTRW/…`), `network`, `keys`, `receive` and `change` (`count`, `from`, `to`, `contiguous`), `first_address`: this HD wallet's public keys `start` to `start + count − 1` of each chain as an animated QR code for a watch-only wallet ([SIGNER.md](SIGNER.md) section 11); every key read from the wallet database must have been checked against the seed (at an unlock in this process, or here with the wallet unlocked), so a wallet opened and not unlocked since refuses (-13), and a key the seed does not derive refuses with `wallet_inconsistent`. Not available to a browser session (the Android app's offline signer calls it itself, within its keys) |
| `decodewatchframes` | `frames` (one or more `LTRW/…` texts, in any order) | what the export holds, as `encodewatchframes` says it (without `frames`), to compare with the signer's screen before `createwatchonly`; refused with reason `watch_export_invalid` or `watch_export_wrong_network` (-4). Works while the wallet database is locked |
| `unlock` | `password`, `timeout` (s, default 600, max 10^8; from a browser default and max 300) | null; the wallet locks itself at the end of the timeout. Wrong passwords count (see "Password attempts") |
| `lock` | | null |
| `changepassword` | `old`, `new` (at least 10 characters) | null; an encrypted database is encrypted again under the new password. Ends every browser session but the one that called it (from the command line: every one). From the command line use `ltr-wallet-cli changepassword`, which reads both passwords |
| `encryptwalletdb` | `password` | `encrypted_db: true`: encrypts `wallet.redb` under the wallet password ([WAL-13]); a locked wallet is then unreadable until unlocked. Not available to a browser session |
| `decryptwalletdb` | `password` | `encrypted_db: false`: writes `wallet.redb` back in plaintext. Not available to a browser session |
| `revealmnemonic` | `password` | `mnemonic`, `passphrase` (command line). To a browser session only for a wallet made from the page whose words were never checked (`words_unchecked`), and then `mnemonic` and `has_passphrase`, never the passphrase; refused otherwise (R-11, see "Web wallet") |
| `websignin` | | `token` for one web sign-in within `expires_in` (600) seconds (command line only; `weburl` uses it) |
| `getrecoverychallenge` | | browser only: `positions`, three word positions (1-based) to check a paper copy against |
| `checkrecoverywords` | `password`, `words` (the words at those positions) | browser only: `correct`; answers the open challenge once, never returns words |
| `splitrecoverywords` | `password`, `threshold`? (default 2), `count`? (default 3) | `threshold`, `count`, `words_per_sheet` (33), `has_passphrase`, `sheets`: the recovery words split into `count` sheets, any `threshold` of which restore the wallet (`2 ≤ threshold ≤ count ≤ 16`; SPEC [WAL-16]); a new set on every call. Single-key wallets only. Parameters are checked before the password; the password counts as a try. To a browser session only under the rule of `revealmnemonic` (see "Split recovery words") |
| `checkrecoverysheets` | `password`, `shares` (the sheets, each a string of words) | `correct`: whether the sheets restore this wallet's words; never returns words. A damaged sheet is refused with its reason before the password is tried; a pass counts as a backup check. Open to a browser session at any time, as `checkrecoverywords` is |
| `getnewaddress` | `label`?, `change`?, `kind`? (`p2pqh`, the default; or a savings kind, `hybrid` (also `p2hyb`) or `p2slh`) | address. A savings kind gives a new savings lock's address (`rlt1y…`, `rlt1r…`, ADR 0020), only where savings are active; elsewhere refused (-8) with the reason, as is `change` with a savings kind. See "Savings" |
| `setlabel` | `ref` (or `address`): an address, a txid or `<txid>:<vout>`; `label` (empty clears) | null; refused for another network's address or a label that breaks the text rules (see "Labels") |
| `listlabels` | | `{address: label}` (address labels; `exportlabels` has all of them) |
| `exportlabels` | | every label as BIP-329 JSON Lines (one string; see "Labels") |
| `importlabels` | `jsonl`, `include_contacts`? (default false) | `addresses` (labels of the wallet's own addresses), `contacts` (labels of other addresses, only with `include_contacts`), `held_back` (`[{address, label, current}]`: the contacts the file would add, rename or clear, not applied), `transactions`, `outputs` (labels set or cleared), `frozen` (coins frozen or unfrozen), `skipped` (records of other BIP-329 types); the file is checked as a whole first (see "Labels") |
| `freezecoins` / `unfreezecoins` | `coins`: `["<txid>:<vout>", …]` | `frozen`: every frozen coin; only an unspent coin of the wallet can be frozen (see "Coin control") |
| `getbalances` | | `confirmed` (spendable), `unconfirmed`, `immature` (mined coins with fewer confirmations than the network asks for: 1,000 on main, 100 on the test networks), `total`: ordinary coins only; when the wallet holds savings coins, also `savings` with the same four fields (see "Savings") |
| `listunspent` | | coins with `txid`, `vout`, `outpoint` (`<txid>:<vout>`), `address`, `label` (the coin's own, else its address's), `amount`, `height`, `confirmations`, `coinbase`, `spendable`, `frozen`, `path`, `kind` (`p2pqh`, `p2pqms`, `p2slh` or `hybrid`); a savings coin has no `address`, its savings `path` and its `lock` (hex) |
| `listtransactions` | `count` (100), `skip` (0), then the search parameters `query`, `direction`, `since`, `until`, `min_amount`, `max_amount` (see "Searching the history") | newest first: `txid`, `status` (confirmed/pending/dropped), `confirmations`, `received`, `sent`, `fee`, `label` (the transaction's own label, if it has one), and `pre_restore_address: true` for a transaction paying a receive address from before the restore (see "After a restore"). Not the work on top: that takes the node's headers for every block listed |
| `gettransaction` | `txid` | as above (with `label`) plus `hex`, `decoded` and `work`: what `gettransactionwork` gives, or `null` when the node did not answer |
| `gettransactionwork` | `txid` | the chain work on top of the payment (see "Work on top of a payment"): `status`, `available` (false with a `reason` when the block the wallet recorded is not in the node's active chain), `height`, `block`, `blocks_on_top` (its confirmations), `work_on_top` (64 hex digits, as the node writes `chainwork`), `work_on_top_hashes` (decimal), `seconds_of_work` (that work at the network's recent rate; `null` without a rate), `rate` (`blocks`, `work`, `seconds`, `hashes_per_second`; `null` on a chain of fewer than three blocks), `tip` (`height`, `hash`), `source: "node"`, `estimate: true`, `note`. Not in a block: 0 blocks, zero work, 0 seconds. A node that cannot answer, or whose chain keeps moving over three reads, is an error (-1) |
| `send` | `address`, `amount`, `fee_rate`? (units/vB), then the spending options, then `request_id`? (position 10; see "Paying once") | `txid`, `fee`, `vsize`, `fee_rate`; `repeated: true` when it answers an earlier payment of the same `request_id` |
| `sendmany` | `outputs` `{address: amount}`, `fee_rate`?, then the spending options, then `request_id`? (position 9) | as `send` |
| `sendall` | `address`, `fee_rate`?, then the spending options, then `request_id`? (position 9) | as `send`, plus `amount`: every spendable coin to `address`, the fee taken from the amount (see "Send everything"). Command line only |
| `sendstamp` | `digest` (a file's stamp digest, 64 hex characters), `fee_rate`?, then the spending options, then `request_id`? (position 9) | `txid`, `digest`, `payload` (the data carrier's program, hex), `vout`, `vsize`, `fee_rate`, `fee`; `repeated: true` as for `send`. A transaction whose one other output is the stamp (see "File stamps"); single-key HD wallets only, unlocked. Command line only
| `createsendallpslt` | as `sendall` | `pslt`, `fee_rate`, `fee`, `amount`: the same payment, unsigned. A browser session may call it |
| `cancelpayment` | `txid`, `fee_rate`?, `allow_high_fee`?, `max_fee_rate`?, `max_fee`? | as `bumpfee`: replaces a pending payment of this wallet with a payment of the same coins to the wallet itself (see "Cancelling a payment"). Command line only |
| `createcancelpslt` | as `cancelpayment` | as `createbumppslt`: the cancellation unsigned. A browser session may call it |
| `listrecipients` | | the addresses this wallet has paid, newest first, at most 500; never its own addresses, nor those of a dropped payment (see "Warnings about the address") |
| `createpslt` | `outputs`, `fee_rate`?, then the spending options | `pslt` (base64), `fee` |
| `bumpfee` | `txid`, `fee_rate`?, `allow_high_fee`?, `max_fee_rate`?, `max_fee`? | `txid` (the replacement), `replaces`, `fee`, `vsize`, `fee_rate`: replaces a pending payment of this wallet with the same payment at a higher fee rate ([POL-6]), under the fee cap; the wallet must be unlocked |
| `cpfp` | `txid`, `fee_rate`?, `allow_high_fee`?, `max_fee_rate`?, `max_fee`? | `txid` (the child), `parent`, `fee`, `vsize`, `fee_rate`: speeds up a pending payment this wallet received, with a payment of its output to the wallet that pays for both ([POL-8]), under the fee cap; refused when the parent spends unconfirmed coins itself |
| `createcpfppslt` | as `cpfp` | as `createpslt`, plus `parent`: the child unsigned |
| `createbumppslt` | as `bumpfee` | as `createpslt`, plus `replaces`: the replacement unsigned, for a watch-only wallet or the web wallet |
| `signpslt` | `pslt`, `allow_high_fee`? (default false) | `pslt`, `signed` (count), `complete`; refused if an output labelled change does not pay this wallet's own change (a receive address or a vault of the wallet's own is not change), or (unless `allow_high_fee`) the fee rate is above 1,000 units/vB or the fee is larger than the amount sent |
| `combinepslt` | `pslts` (copies of one PSLT signed by different cosigners) | `pslt` with every signature, `complete` |
| `finalizepslt` | `pslt`, `broadcast` (true) | `txid`, `hex`, `broadcast` |
| `decodepslt` | `pslt` | `complete` (every input has the signatures it needs among those that verify), inputs (amount, address, path, `signed` (likewise, for the input), `kind`, `signatures` (those that verify), `signatures_needed` (null for a multisig input whose policy neither the PSLT nor the wallet's setup gives), and for a multisig input `multisig`: `threshold`, `cosigners` and `signed_by`, the places in setup order whose signature verifies), `signatures_missing` (valid signatures still needed over every input, null when one input's need is unknown), outputs (amount, address, payment/change role as the PSLT claims it, `kind`, and `lock` in hex when there is no address), `fee`, `network_matches`; with a wallet loaded also each output's `mine` (`change`, `receive` or null: judged by the wallet's own keys, derived again from the recovery words when unlocked) and each input's `mine`, `leaves_wallet` (the wallet's inputs less its own outputs), `sent` (what of that goes to others: less the fee, which the wallet is taken to pay), `verified` (its own outputs were checked against the recovery words), `fee_rate` (each input sized from the lock it spends, never from a witness already there) `warnings` (why `signpslt` would refuse; another party's input and output passing through the transaction change neither figure), `notices` (what to know before signing that is no refusal: an output to a savings key of this wallet where savings outputs are not protected yet, or where this wallet follows no chain and cannot tell; such an output counts as leaving the wallet, `mine` null), `notice_items` (the same notices by name, one for each entry of `notices` and in the same order, for a screen in its own language: `kind` `savings_not_active`, `output`, `from` the height savings outputs are protected from, null when none is set, and `known`: true when the wallet follows the chain and knows that height is not reached, false when it follows no chain and cannot tell), `refusal` (the reference signer's refusal, [SIGNER.md](SIGNER.md) section 6: `reason` one of `false_change`, `outputs_exceed_inputs`, `unsized_multisig_input`, `fee_rate_above_limit`, `fee_above_amount_sent`, `overridable` (only the two fee reasons; `allow_high_fee` on `signpslt`), and `output`, `input` or `fee_rate` where they apply; null when it would sign), and for each output it judges its own single-key change or receive output the key's `path` and its `key_index` on its chain (so a signer can show the index, [SIGNER.md](SIGNER.md) section 11). Always: the transaction's `version` and `lock_time`, each input's `sequence`, and a data-carrier output's bytes as `data` in hex, so a signer can show delays and data. `signpslt` removes a signature that does not verify from an input this wallet signs, and signs it |
| `exportmultisigkeys` | `count`? (default 1,000, or as many as waiting keys were made with; at most 1,000 from a browser session, 100,000 otherwise), `start`? (default 0), `password`?, `frame_bytes`? | this device's multisig keys (account 1) `start..start + count` on each chain as a bundle, for the cosigners' multisig wallets, with its `key_id` and, with `frame_bytes`, its `frames`: from an HD wallet or a cosigner's shared wallet (its next batch, with `cosigner`, its place in the setup, and the `setup_id` the batch follows), unlocked; with no wallet loaded, from the keys `createmultisigkeys` made, with their `password`. A coordinator has no keys to export |
| `importmultisigkeys` | `cosigners` (later bundles or their frames, one per cosigner, in setup order), `dry_run`?, `setup_id`? | the new setup as `createmultisig` describes it (its new `setup_id`, for the cosigners to compare), `added`, `keys_left`; a cosigner's wallet needs to be unlocked (`wallet_locked`: it checks its own keys in the batch against its words). `dry_run`: the same answer, nothing written. `setup_id`: the new fingerprint as it was compared, all 40 digits; a batch that makes another one is refused before anything is written (`setup_id_mismatch`, `setup_id_length`), and a browser session must give it (`setup_id_needed`). When blocks were scanned already, the wallet scans again from its birth height (`rescanning`), since another device may have handed out one of the new addresses before |
| `exportmultisigsetup` | | the shared wallet's setup as a backup file: `{format: "lataris-multisig-setup", version: 1, network, threshold, setup_id, cosigners: [bundle, …]}` in setup order, public keys only; `createmultisig` takes its `threshold`, `cosigners` and `setup_id` as they are |
| `recordsetupsaved` | | a person said that they saved the setup file: `getwalletinfo` then says `multisig.setup_saved` until the setup changes (`importmultisigkeys`), and the pages stop asking for it. A shared wallet's only (`not_multisig`) |
| `exportwatchkeys` | `count`? (default 1,000, at most 100,000), `start`? | a watch-key bundle (SPEC [WAL-6]): `{format, version, network, keys: [{path, public_key}]}`. Without `start`, every key from index 0 to `count` beyond the highest used on each chain; with it, indices `start..start + count`. Keys not derived yet, and keys read from the wallet database not yet checked against the seed (at an unlock in this process), need the wallet unlocked; a key the seed does not derive refuses the export (`wallet_inconsistent`) |
| `rescan` | `gap`? (20 to 5,000) | `rescanning_from` (the birth height), `gap_window`, `keypool`: forgets the synced blocks and scans again from the birth height, handing out no address until the scan is at the tip. With `gap`, first keeps that many unused addresses past the highest used or handed-out index on each chain and derives their keys (see "The address window"); refused (-8) above 5,000 or below 20 and on a watch-only wallet, and (-13) on a locked HD wallet. A browser session may call it only with `gap` (-8 without) and only with the wallet unlocked (-13) |
| `getreceiveaddress` | `label`? | the address to show for receiving: the newest one handed out until something pays it, then a new one ([WAL-5]) |
| `listreceiveaddresses` | | newest first: `address`, `index`, `label`?, `tx_count`, `received`, and `pre_restore: true` for an address from before the restore, which the wallet does not hand out again |
| `listaddressbook` | | labelled addresses sorted by label: `address`, `label`, `mine` (false: a contact) |
| `createinvoice` | `amount`, `label`?, `message`?, `expires_in`? (seconds, default 86,400, 1 to 31,536,000) | a payment request on a fresh receive address (SPEC [WAL-8]): `id`, `address`, `uri`, `amount`, `label`, `message`, `created`, `expires`, then the status fields of `getinvoice`. The amount is at least the dust limit (5,000 units); a label also labels the address. Refused when the label and message would make `uri` longer than 4,096 bytes (the most any wallet reads): within 256 characters each, text in a non-Latin script can pass that, as one character can take 9 bytes encoded |
| `getinvoice` | `id` | the invoice and its status now: `status` (`unpaid`, `pending`, `paid`, `underpaid`, `overpaid`, `expired`), `late`, `received`, `unconfirmed`, `confirmations`, `txids` (see "Payment requests") |
| `listinvoices` | | every invoice as `getinvoice` gives it, newest first |
| `getwebhookinfo` | | `enabled`; with webhooks on, `origin` (scheme, host and port only: never the path or query), `allow_private`, `warning` (only for plain `http://` to a host that may be on the internet: see "Webhooks"), `pending`, `max_pending`, `next_attempt`, `delivered` (since start), `last_delivered`, `last_error`, `failed`; always `secret_file`. Not available to a browser session |
| `getwebhooksecret` | | `secret` (made now if there is none), `header`, `signed`: for the webhook receiver (see "Webhooks"). With webhooks running, an error if `webhook.secret` was deleted or changed since the service started (they still sign with the old one until a restart). Not available to a browser session |
| `validateaddress` | `address` | `{valid: true, address, kind, savings, mine?, label?, chain?, index?, path?}` or `{valid: false, error}`; `kind` is `p2pqh`, `p2pqms`, `p2slh` or `p2hyb`, `savings` true for the last two (valid only where savings are active, ADR 0020); `chain`, `index` and `path` say where one of the wallet's own addresses (or savings keys) is, from the keys it holds (compare with `ltr-wallet-cli check-address` offline) |
| `estimatefees` | | `fast`, `normal`, `slow`: `{fee_rate, blocks}` for 1, 6 and 144 blocks (each at least 1 and at least the slower one's), `estimated` (false while the node has no fee history), `spend_cost` (`fee_rate`: the normal estimate, `input_weight`: the weight of one signed P2PQH input, `amount`: what spending one output costs at that rate), `fee_cap` (`max_fee_rate`, `max_fee`: the defaults) |
| `getrecoverycard` | | the non-secret fields of a recovery card (SPEC [WAL-9]): `network`, `words` (24), `scheme`, `derivation`, `wallet_file_version`, `software`, `created` (Unix time, null for wallets made before it was kept), `birth_height`, `self_test_address`, `self_test_path`; single-key wallets only. Never the words |
| `testrestore` | `words` (or `shares`: split recovery words, a list of sheets), `passphrase`? | `address` (the receive address at index 0 the words give), `matches` (it is this wallet's self-test address); imports and keeps nothing; words that are not 24 valid words with a correct checksum are refused (-8), and so is a wallet without a self-test address (multisig, watch-only), as for `getrecoverycard`. Not available to a browser session (finding R-11) |
| `encodepsltframes` | `pslt`, `frame_bytes`? (default 300, 1 to 2,500) | `frames`: the PSLT as animated-QR frames (SPEC [WAL-10]) |
| `decodepsltframes` | `frames` (any order, copies allowed) | `pslt`; refused when a frame is missing, malformed, of another PSLT, or the checksum does not match |
| `signmessage` | `address`, `message` | the signature (base64, SPEC [WAL-11]); the wallet must be unlocked and the address one of its own single-key addresses (see "Signing messages") |
| `verifymessage` | `address`, `signature`, `message` | true or false; needs no wallet. A malformed signature is -8, an address that is not a single-key address of this network -5. The node has the same method |
| `getwallethealth` | | `note` (a health check is not a guarantee), `checked_at`, `findings` (sentences, empty when no check found anything), `backup` (`has_words`, `last_verified`, `days_since`, `check_due`, `reminder_days`), `keys` (`receive_left`, `change_left`, `can_derive_more`, `warn_below`), `unconfirmed` (`pending`, `over_24h`: `[{txid, since, hours, outgoing}]`), `webhooks` (`enabled`, `failed`, `pending`, `failing`: counts only), `recent_reorgs` (last 7 days, as `listwalletevents`), `node` (see "Wallet health") |
| `exporttransactions` | | the history as CSV text (see "Exporting the history") |
| `listwalletevents` | `count`? (default 100) | newest first: `id`, `time`, `kind` (`reorg`), `fork_height`, `blocks`, `txs` (`[{txid, height_before, status, confirmations?}]`: where each stands now), `summary` |
| `getsavingsinfo` | | `available`, `reason` (why not: the network, or a wallet without a mnemonic), `network`, `activation_height`, `offered_from` (the height from which the wallet offers savings: the activation height and the wait after it), `recommended` (`hybrid`), `kinds`, `notice`, `coins`, `balances`, `standard_confirmed`, `locks` (handed out, newest first, each with `received` and `tx_count`), `migration` (in progress, or null). See "Savings" |
| `getsavingslock` | `kind`? (`hybrid`, the default, or `p2slh`), `new`? (default false) | `kind`, `address` (ADR 0020: `rlt1y…` or `rlt1r…`), `version`, `program`, `lock` (hex encoding), `index`, `path`, `ml_path` (hybrid), `notice`: the lock to receive into, the same one until something pays it. Refused (-8) where savings are not active |
| `migrate` | `dry_run`? (default **true**), `fee_rate`?, `batches`? (default 1, at most 100), `spacing_blocks`? (default 0), `allow_high_fee`?, `max_fee_rate`?, `max_fee`?, `cancel`? | the plan: `target`, `fee_rate`, `tip`, `continuing`, `spacing_blocks`, `batches` (`coins`, `count`, `vsize`, `input`, `fee`, `output`, `not_before`, `due`, `over_cap`), `due_now`, `skipped_dust`, `skipped_frozen`, `skipped_waiting`, `total_input`, `total_fee`, `total_output`, `notice`, `dry_run`; a run (wallet unlocked) adds `sent` (txids) and `schedule`. `cancel: true` ends a migration in progress: `cancelled`. See "Savings" |
| `getvaultinfo` | | `available`, `reason`, `reason_code` (why not: `vaults_unavailable` on main, `vaults_not_multisig`, or policy trees not active), `network`, `main_switch` (`treevault::VAULTS_ON_MAIN`), `block_seconds`, `tip`, `catching_up` (the wallet or its node is behind the chain, or the wallet reads blocks again: coins may be missing and no date can be worked out), `rescanning` (the wallet reads blocks again, or a restored one for the first time: it hands out no address, so a vault can be renewed, and closed only to an address that is given), `scan` (the one-time vault scan, as `getwalletinfo`'s `vault_scan`), `wallet_kind`, `max_delay_blocks` (65,535), `notice` and `notice_code` (what is said before a vault is made), `vaults` (each: `id` (the root), `address`, `kind`, `role` (`owner`, `recovery`, `watch`), `label`, `state`, `unlock_height` or `delay_blocks`, `total`, `confirmed`, `pending`, `claimable_now`, `owner_can_spend`, `claimable_from`, `coins`, `sheet_available`, `funded` (whether a block has held its coins), `spend_pending` (a payment out of it waits for a block, whoever sent it), `claim_pending` (that payment is the recovery key's claim), `claimed_by_recovery_key` (a block holds a claim of its coins), `claimed` (their value), `closed_by_owner` (the owner took coins out, in a block: a claim then took only a part), `pending_spends` (spends that wait for a block and that this wallet can replace), `txids`), `total`. `state` is `waiting_for_funds`, `funding_dropped`, `pending`, `locked`, `spendable`, `active`, `waiting`, `claimable`, `claimable_by_recovery_key` or `closed`. See "Vaults" |
| `createvault` | `kind` (`locked` or `recovery`), `amount`, `unlock_height` (locked) or `delay_blocks` (recovery), `recovery_key` (recovery), `fee_rate`?, `label`?, `dry_run`? (default **true**), `request_id`? (as `send`: a repeat answers with the same vault and `repeated: true`, and never makes a second one) | a dry run: `amount`, `fee`, `recovery_fingerprint`; a run (wallet unlocked) funds the vault: `txid`, `address`, `fee`, `vault`, and for a recovery vault `sheet` (as `getvaultsheet`, plus `file`: where it was written before the funding was sent, or null with no wallet directory) |
| `spendvault` | `vault`, `action` (`close`, `renew` or `claim`), `address`? (default: a new address of this wallet; not with `renew`), `fee_rate`?, `dry_run`? (default **true**), `replace`? (default false: take the place of the vault's `pending_spends`, at a higher fee), `allow_high_fee`? (default false: pay a fee above the wallet's cap; a run then needs `confirmed_fee`), `confirmed_fee`? (an amount: a run that would pay more is refused, `vault_fee_rose`), `confirmed_total`? (an amount, the plan's `total`: a run that would take less, or that finds a spend waiting which it was not asked to replace, is refused, `vault_spend_changed`) | `action`, `coins`, `coins_left` (did not fit in one standard transaction, or would have made it dearer), `claims_left` (waiting claims it does not take the place of), `claims_too_dear` (those that cost more to stop than their coins are worth), `coins_uneconomic` (worth less than their fee), `coins_immature` (block rewards that cannot be spent yet), `replaces` (the txids it takes the place of), `fee_rate` (with `replace`, at least 1 above theirs), `asked_fee_rate` and `replace` (what a run is given to come to the same), `total`, `fee`, `amount`, `destination`; a run adds `txid` and `complete: true`, or, in a watch-only wallet, the unsigned `pslt` and `complete: false` |
| `getvaultsheet` | `vault` | `sheet`, `text` (for a file), `file_name`, `address`, `owner_fingerprint`, `recovery_fingerprint` (40 hex digits in groups of four), `checksum` (40 hex digits) |
| `importvaultsheet` | `sheet` (the JSON, or its text), `dry_run`? (default false), `confirmed_from`? (the first block of the plan) | `vault`, `rescan_from` (the height scanned again, or null), `checksum` (the whole check code) and `short_checksum` (the sheet has only its first 16 digits, as an earlier version wrote it); a dry run changes nothing and answers with `vault_id`, `known`, `rescan_from`, `rescan_blocks`, `confirm` and the same two. Refused, with nothing changed, when it reads more than 43,200 blocks again and `confirmed_from` does not say so (`vault_sheet_reads_far`), and when the node no longer has the first block (`blocks_missing`) |
| `getvaultrecoverykey` | `new`? (default false) | `key` (`ltrkey1.…`, to give to a vault's owner), `index`, `fingerprint` (40 hex digits in groups of four), `path`: the same key until `new` (wallet unlocked) |
| `help`, `stop` | | |

Without `fee_rate`, the node's `estimatesmartfee 6` is used (at least 1 unit/vB). A `fee_rate` above 1,000 units/vB is refused: a typo in a custom rate cannot burn the payment.

The **spending options** of `send`, `sendmany` and `createpslt`, by name or by position after the method's
own parameters: `inputs` (coins to spend, `["<txid>:<vout>", …]`), `add_inputs` (default: false when
`inputs` is given, so only those coins are spent), `allow_uneconomic` (send an output worth less than
spending it costs), `allow_high_fee` (lift the fee cap), `max_fee_rate` and `max_fee` (raise or lower the
cap for this payment; not together with `allow_high_fee`), `include_savings` (default false: let coin
selection add savings coins, where they are active; see "Savings").

### Send everything
`sendall` (and `createsendallpslt`, which only builds the PSLT) pays **every spendable coin** to one address,
**the fee taken from the amount**: the address gets the coins' total less the fee at `fee_rate` for the exact signed
size, and there is no change, so nothing is left behind. The spending options apply: with `inputs` and
`add_inputs: false` only the named coins are swept; frozen coins are never taken; savings coins only with
`include_savings` (or when named). It is refused (-8) when the coins do not cover the fee and the dust limit of
the address, or when there is nothing to spend; the fee cap (-50) and the dust warning (-51) hold as for `send`.
`amount` in the answer is what the address gets. The web wallet's "Send everything" calls `createsendallpslt`,
shows the decoded PSLT (the exact amount, the fee), and signs that PSLT.

### Paying once
`send`, `sendmany`, `sendall` and `sendstamp` take an optional `request_id`: your name for this one payment, 1 to 64
characters of `A-Z a-z 0-9 . _ : -` (a withdrawal's id in your own records, for example). The wallet keeps it,
with a hash of the call's other parameters and the transaction, in its database, in the same commit as the
transaction and before the transaction is handed to the node. Then:

- the same `request_id` with the same parameters answers the first payment (`txid`, `fee`, `vsize`, `fee_rate`
  as the fee over the size rounded up, `status` (pending, confirmed or dropped), for `sendall` also `amount`,
  and `repeated: true`) and builds nothing new; a transaction not yet in a block is handed to the node again
  (the same transaction, so nothing more is paid), and a node that refuses it or cannot be reached is reported
  as `broadcast_error` in the answer, never as a refusal of the repeat. The id is looked up first, before
  anything that can change between a call and its repeat (the fee estimate and the dust check, the balance,
  the lock, the node): a repeat answers even when a new payment would now be refused. Only a wallet whose
  encrypted database is locked cannot look (-13, `wallet_db_locked`): unlock it and repeat. This holds for two
  calls at once, after a restart of the service and after a rescan;
- the same `request_id` with other parameters (another amount, address, fee rate or option) is refused (-8,
  reason `request_id_reused`, the first payment's `txid` in the error's data). The parameters are compared as
  sent, so repeat a request exactly: the same names or positions, the same amount text;
- a malformed `request_id` is refused (-8, reason `invalid_request_id`);
- every answer of a call with a `request_id` echoes it (`request_id`), and so does every error (`request_id` in
  its data), the errors after the payment was recorded included (those also carry its `txid`).

`createvault` takes one as well ("Vaults"): the repeat answers with the vault, its sheet and its funding. An id whose
funding the node refused, so that nothing was sent and no vault is kept, is free for another attempt.

**Ask before the first payment with an id.** `getwalletinfo` answers `request_ids: true` on a service that keeps
them. An older one (release 0.1.1 before this change: versions do not tell them apart) ignores the parameter,
pays at every repeat, and does not echo the id: check `request_ids` once before paying with ids, and stop if it
is missing. The SDKs do this themselves and refuse, sending nothing.

**A call that timed out, or whose connection broke, may or may not have paid.** Repeat it with the same
`request_id` and the same parameters, never with a new id: if the first call paid, the repeat answers that
payment; if it did not, the repeat makes it. A broadcast that failed after the payment was recorded says so
with the `txid` in the error's data; the repeat hands that transaction to the node again. A request id names
one payment for the life of the wallet: a payment that was dropped (`gettransaction` shows `dropped`) is not
made again under its id. A dropped transaction can still be mined later if someone kept it, so before paying it
again under a new id, cancel it for good by spending one of its coins: `send` to an address of this wallet
with that coin in `inputs` (`add_inputs: true`), and wait for that to confirm. Who may use it is who may call
the method: `sendall` and `sendmany` are the command line's, as is `send`.

The ids live only in `wallet.redb`: **a wallet restored from its recovery words knows none of them**. Before
repeating a payout on a restored wallet, look for its payment in `listtransactions` (or the recipient's
records): a repeat there makes a new payment.

The ids are meta records of `wallet.redb` (`request/<id>`), encrypted with the rest when the database is; a
release from before this keeps them untouched and opens the wallet as before.

### Cancelling a payment
`cancelpayment` (and `createcancelpslt`) replaces a **pending** payment this wallet funded in full with a payment
of **the same coins to the wallet itself**, at a higher fee rate (default: the node's estimate, at least a quarter
above the payment's own, [POL-6]). It is `bumpfee` with every payment dropped: the same inputs and lock time, one
output (to a change address of the wallet), the extra fee taken from it, and more confirmed coins only if it is
too small. It never turns into a fee-only transaction: if the coins cannot pay that fee and leave an output
worth keeping, it is refused (-8). The old payment becomes `dropped` once the node takes the replacement.

A cancellation is not a promise. A node that already mined the first payment keeps it, and so does every node
once it is in a block: the web wallet says so before it is signed, shows the replacement in full (one output,
back to the wallet, and its fee), and signs it only if it pays nobody else.

### Searching the history
`listtransactions` takes, after `count` and `skip`, search parameters (by name or by position 2 to 7); every one
given must hold:

| Parameter | Meaning |
|---|---|
| `query` | text, in any case, found in the transaction id (any part of it), its label, an address it pays, or the label of such an address; blank means no search |
| `direction` | `in` (the balance grew) or `out` (it shrank, the fee included) |
| `since`, `until` | the time the wallet first saw the transaction, Unix seconds, both ends included |
| `min_amount`, `max_amount` | the change to the balance, either way, as decimal coins (the fee counts for a payment sent) |

A search that matches nothing is an empty list, never an error; `since` after `until` matches nothing. Paging
(`count`, `skip`) applies to the matches. The web wallet's History keeps the search in its page address and asks for
one row more than a page to know whether there is a next page. A transaction's **label** is set with `setlabel`
(`ref` a txid, empty clears), exported with `exportlabels`, and shown by History and the transaction page.

### Warnings about the address
The web wallet's Send checks the addresses of the PSLT it is about to sign, not what was typed. Against the
address book and `listrecipients` it warns when an address is a **look-alike** (a different address with the same
first four and last four characters after the network prefix as one the person knows: the first character after
the prefix is the address version) and then asks for a tick that every character was compared before it offers
to send; and when it is a **first-time** address (never paid, not in the address book, not the wallet's own).
After signing, the PSLT that came back is decoded again and broadcast only if it is the payment that was checked
(same transaction id, outputs and fee).

### Recovery passphrase on creation
`createwallet` always took `passphrase`; the web wallet's Create offers it under "Advanced", collapsed, typed twice,
with the warning that the 24 words alone then open a different, empty wallet and that a lost passphrase cannot be
recovered. The three-word check afterwards covers the words only.

### Work on top of a payment
What an attacker would have to redo to take a payment back is the chain work on top of it, not the number
of blocks (ADR 0014, review finding R-02). `gettransactionwork <txid>` (and `gettransaction`'s `work`) gives
it with the explorer's definitions (`work_behind`), so the wallet and the explorer show the same figure:

- **work on top** = `chainwork(tip) − chainwork(parent of the payment's block)`: the block's own work and
  every block after it, in expected hashes (the same as the Python SDK's `NodeClient.work_on_top`);
- **the network's recent rate** = the work of the last 120 blocks below the tip, divided by the seconds
  between the time of the block before them and the tip's time; never measured from the genesis block,
  whose time is set before launch (a chain of fewer than three blocks has no rate);
- **seconds of work** = work on top × rate seconds ÷ rate work, rounded down: how long the whole network,
  at its recent pace, needs for that much work. An attacker with more hash power needs less.

The rate uses the blocks' own times, as the explorer does. The SDK's `work_rate` uses median times past
and a default window of 1,440 blocks instead, so its `seconds_of_work_on_top` can differ from this figure on
the same chain: a tip stamped up to 2 hours ahead ([BLK-8]) stretches the explorer's and the wallet's span
and lowers the rate, which raises the seconds shown (over 120 one-minute blocks, up to about double). The
figure is relative to the network's own pace: when hash rate leaves and difficulty follows it, it does not
fall, so compare the work itself with an absolute floor too (docs/EXCHANGES.md).

**Where it comes from, and what a lying node can do.** The wallet keeps only the hashes of the blocks it
followed, not their headers, so the figure comes from the node: `getblockheader` (`chainwork`, `time`,
whether the block is in its active chain) for the tip, the payment's block, its parent and the block the
rate is measured from. The service checks that the payment's block is the one the wallet recorded at that
height and is in the node's active chain, and reads the tip again at the end (three attempts), so a
reorganisation while it reads gives an error or "not available", never a figure that mixes two chains.
Nothing is checked against proof of work: a node that lies can report any chain work and any times, so any
figure, just as it could report any number of confirmations. Use your own node.

The web wallet's transaction page shows it in the confirmation meter: "About N minutes of the network's
work is on top of this payment", the usual waits (about a minute of the
network's work for small payments, ten minutes for everyday amounts, an hour for large ones) and that
confirmations are never final. Without the figure (not in a block yet, the node did not answer, the block
is not in the node's chain, no rate yet) and on the payment requests page, the meter counts blocks as
before (1, 10 and 60 on main). `listtransactions` does not carry the figure (it would take the node's
headers for every block listed); webhooks still step by confirmations.

### Coin control
`listunspent` lists every coin with its label, confirmations and whether it is frozen. A frozen coin
(`freezecoins`, `ltr-wallet-cli coins freeze <txid>:<vout>`) is never chosen by coin selection, by a fee
bump that needs another coin, or by a child payment (CPFP); it stays frozen across restarts (it is kept in
`wallet.redb`) until `unfreezecoins`. A coin can be frozen before the wallet has seen it, through a label
file (see "Labels"), so a restored wallet finds it frozen.

A payment can name its coins (`inputs`, `ltr-wallet-cli send … --coin <txid>:<vout>`): they are spent first,
in the order given, and only they unless `add_inputs` is true, in which case unfrozen coins are added if they
are not enough. A named coin that is frozen, unconfirmed, an immature coinbase, not the wallet's, or named
twice is refused. The web wallet's Send page has a "Choose coins" panel: a list of coins with their labels
and state, each with a check box (disabled for a frozen or unconfirmed coin) and a Freeze or Unfreeze button;
with no box ticked the wallet chooses.

### Fee cap
The wallet does not build a payment, a fee bump (`bumpfee`, `createbumppslt`) or a child payment (`cpfp`,
`createcpfppslt`) that pays more than its cap unless told for that payment (the same three parameters,
after `fee_rate`):

| Limit | Default | Override |
|---|---|---|
| fee rate | 100 units/vB | `max_fee_rate` (1 to 1,000), or `allow_high_fee` |
| fee | 0.01 LTR (1,000,000 units) | `max_fee`, or `allow_high_fee` |

The rate is checked twice: the rate asked for, then the built transaction's fee against `max_fee_rate` ×
its signed vsize, because a payment without change adds what is left over to the fee. Coin selection's
changeless match can leave up to the cost of a change output and of spending it to the fee, nearly twice
the rate at a rate near the cap; when that would break the cap, the payment is built with change instead,
and refused only if no selection with change is possible. A bump's own fee is checked the same way (it
pays at least the old fee plus its own size, [POL-6], and change below the dust limit goes to it). A
child's fee is checked against `max_fee` and against `max_fee_rate` × the vsize of parent and child
together: the most it pays at the cap if the parent paid nothing. Exactly at a cap passes; one unit over
is refused (error -50). `allow_high_fee` lifts the cap but not the limit of 1,000
units/vB on any rate: on the rate asked for and on the transaction built, where a changeless match above
1,000 units/vB gives way to a selection with change, and is refused (-8) if there is none. The cap is a guard against a mistyped custom rate, not a judgement of what fee is
right: every signed P2PQH input carries an ML-DSA-65 key and signature, so a payment that spends many
coins can reach 0.01 LTR below 100 units/vB, and then needs `max_fee` or `allow_high_fee`. The CLI's `send --max-fee-rate`, `--max-fee`
and `--allow-high-fee`, and the web wallet's "Allow a high fee for this payment" box, set these. A speed-up
(below) asks for at least a quarter above the payment's rate, so one of a payment above 80 units/vB, or one
during a fee spike, can break the cap: the web wallet's "Speed it up" then shows the refusal and an "Allow a
high fee for this speed-up" box, which passes `allow_high_fee` for that bump or child, and for signing it.

### Dust warning
A payment output worth less than the fee of spending it later is uneconomic: its receiver would pay more
to use it than it holds. The cost is the fee of one signed P2PQH input (its weight is measured on a
transaction with a full-size ML-DSA-65 key and signature, `ltr_wallet::fees::p2pqh_input_weight`) at the
node's current estimate (`estimatesmartfee 6`), or at the payment's own fee rate when that is higher.
Exactly the cost is not uneconomic; one unit less is. At 1 unit/vB the cost is below the dust limit of 5,000
units every output must meet anyway; at higher rates it is above it. `send`, `sendmany` and `createpslt`
refuse an uneconomic output (error -51) unless `allow_uneconomic` is given. The CLI's `send` asks on the
terminal ("Send it anyway? [y/N]"), or takes `--allow-uneconomic`; the web wallet's Send page warns below
the amount and sends only after "Send it anyway" is ticked. Such a payment always pays a fee larger than
itself, which the signer also refuses unless told ([WAL-4]), so a confirmed uneconomic payment is signed
with that check lifted (the fee cap still applies).

### Labels
Addresses, transactions (a txid) and outputs (`<txid>:<vout>`) can each have a label (`setlabel`,
`ltr-wallet-cli labels set <ref> <label>`): at most 256 characters, without control or text-direction
characters (the [WAL-8] rules). A coin shows its own label, else its address's. Labels and frozen coins are
kept in `wallet.redb`; they are not in the 24 words, so a restore starts without them.

`exportlabels` (`ltr-wallet-cli labels export > labels.jsonl`, or Settings, "Export labels", in the web
wallet, which saves a file in the browser) writes them in the JSON Lines format of BIP-329, one record per
line: `{"type": "addr" | "tx" | "output", "ref": …, "label": …}`, addresses first, then transactions, then
outputs; a frozen coin's record carries `"spendable": false`. `importlabels` (`labels import <file>`, or
Settings, "Import a label file") reads the same format: records of the BIP-329 types `input`, `pubkey` and
`xpub` are skipped and counted, unknown fields ignored; an empty label clears one; `"spendable"` on an
output freezes (`false`) or unfreezes (`true`) it; a later line about the same thing wins. The whole file
is checked before anything changes, and one bad line refuses all of it, naming the line: not a JSON object,
no `type` or `ref`, a reference of the wrong form, an address of another network, a label that is not
text or breaks the text rules, a record with neither a label nor `spendable`. Limits: 1 MiB per file, 4,096
bytes per line, 20,000 records.

A label of an address that is not the wallet's own is an address-book entry: Send offers it by name, and
shows "<label> (from your address book)" when that address is pasted. A label file from elsewhere could add
"Landlord" for its own address, or rename the real landlord's. So an import applies only the labels of the
wallet's own addresses (and of transactions and outputs); those of other addresses are left out and listed
in `held_back`, each with the label the file gives it and the one it has now. The web wallet shows them
under the import ("Add them to the address book" or "Leave them out"); the CLI prints them, and
`labels import <file> --include-contacts` (`include_contacts`) applies them. An address the wallet has not
derived yet (beyond the look-ahead of a restore that has not synced) counts as another's until it is.

### Recovery card
`/recovery-card` in the web wallet (Settings, "Print a recovery card") is a printable page (SPEC [WAL-9]):
the network, the mnemonic scheme (BIP39 English, 24 words), the derivation pattern
`m/204'/<coin>'/0'/<change>'/<index>'`, the wallet file version (1), the software version, the date the wallet
was created on this service (restores included; "not recorded" for wallets made before this was kept), the
block it scans from, the date printed, and the self-test address: the receive address at index 0,
`m/204'/<coin>'/0'/0'/0'`. A correct restore derives it (`listreceiveaddresses` lists it at index 0, with its
history), but hands it out on Receive only while nothing has paid it: once it was paid, Receive shows a newer
address, so comparing Receive with the card is no test. A restore test is. The browser never receives the words
once they are checked (review finding R-11), so the card has 24 numbered blank lines to write them on by
hand, and a "passphrase used: no / yes" line (the passphrase itself belongs elsewhere). Its print style
leaves out the navigation and everything but the card; the page loads nothing from the internet.

The restore test derives the self-test address from the words (and a passphrase, if one was used) and
says whether it matches (`testrestore`; a multisig or watch-only wallet has no card and no test). It needs
all 24 words, so it runs on the computer that runs the wallet service, not in the browser:
`ltr-wallet-cli call testrestore -` reads the words from standard input, so they stay off the command line
(a passphrase follows the dash). The service uses them for this derivation only, and neither imports nor
stores them. It refuses `testrestore` to a browser session, like `revealmnemonic`; the card page's "Test a
restore" says that it runs on the wallet service's computer (with no command line on the page) and points to
Settings' three-word check for a check from the browser.
`getrecoverycard` gives the card's fields from the command line too.

### Split recovery words
A wallet's recovery words can also be kept as **sheets**: any `T` of `N` sheets restore the wallet, and fewer
reveal nothing of it (SPEC [WAL-16]). Two of three is the default; up to 16 sheets, and at least 2 needed. Give
the sheets to different people or keep them in different places: one lost sheet does not lose the wallet, and
one found sheet does not give it away.

The sheets follow SLIP-39, the published standard for Shamir's secret sharing of wallet backups (SatoshiLabs,
"Shamir's Secret-Sharing for Mnemonic Codes"), with its own list of 1,024 words. What is shared is the 32 bytes
of BIP39 entropy behind the 24 recovery words ([WAL-1]): combining the sheets gives those 32 bytes back, and
from them the same 24 words and the same wallet. A Lataris set is one group of `T` of `N` member sheets with
the extendable backup flag set, iteration exponent 1 and an empty SLIP-39 passphrase; each sheet has 33 words,
and every sheet of a set starts with the same two words. The wallet's recovery passphrase, if one was set at
creation, is never on a sheet: keep it as before, and give it at a restore.

What works elsewhere, exactly: any SLIP-39 tool combines Lataris sheets to the same 32-byte master secret,
and that secret, read as BIP39 entropy, gives the 24 words. A hardware wallet or app that takes SLIP-39 shares
and derives its keys from the master secret directly (as SLIP-39 wallets of other coins do) does not show this
wallet: it would derive other keys from the same 32 bytes. Lataris reads sheets made by other SLIP-39 tools too
(several groups, either flag value, any length), but only a set whose secret is 32 bytes restores a wallet.
A set's iteration exponent sets how long its sheets take to read, each step doubling it: the wallet service and
the browser wallet read sets up to exponent 4 (Lataris writes 1), and `ltr-wallet-cli restore --sheets
--allow-slow-sheets` or `check-sheets --allow-slow-sheets` reads any.

**Making the sheets.** From the command line, `ltr-wallet-cli split-words --threshold 2 --count 3` (the
running service, the wallet password asked as for every command) prints each sheet on its own line of standard
output, with what it is on standard error; each call makes a new set, and sheets of different sets do not
combine. `splitrecoverywords` works on a single-key wallet's words. A cosigner's shared wallet has 24 words of its own,
but they restore it only together with the setup file, so no sheets are made of them there; words that were split
elsewhere do restore it (`createmultisig` with `shares`). A watch-only wallet has no words. A browser session may make sheets
only under the rule that lets it see the words again (see "The web wallet"): for a wallet made from the page
whose words have never been checked. The browser wallet makes them only while a wallet is being created,
before it is sealed.

**Checking them.** `ltr-wallet-cli check-sheets` reads `T` sheets from standard input, one per line, and says
whether they restore the running wallet (the restore test, `testrestore` with `shares`; a recovery passphrase
comes from `LTR_WALLET_PASSPHRASE`). `checkrecoverysheets` compares them with the wallet's words using the
password, and in a browser takes the place of the three-word check at creation; a browser may also use it at any
later time, as it may check the words. Neither returns the words; a pass counts as a backup check for "Wallet
health".

**Restoring from them.** `ltr-wallet-cli restore --sheets` reads the sheets from standard input, one per line
(a recovery passphrase from `LTR_WALLET_PASSPHRASE`); `createwallet` takes `shares` in place of `mnemonic`, so a
page that restores from sheets never sees the 24 words; the browser wallet restores from sheets the same way.
Give exactly as many sheets as the set needs, in any order; case and extra spaces do not matter.

**The screens.** The web wallet (also shown by the desktop and Android apps) and the browser wallet offer the
same flow. At creation, beside the 24 words and while they are not yet checked, "Split the backup into sheets" asks
for the number of sheets (2 to 16, default 3) and how many restore (default 2), says in one sentence what the choice
means, and shows the sheets one at a time ("Sheet 1 of 3"), each with a print view of one sheet per page and the
line to keep each sheet in a different place. The check that follows takes the needed number of sheets in full, one
at a time; a refused sheet is explained by its reason from the list below, and a wrong word is named by its
position. Restore offers "24 words" or "Sheets", the first valid sheet says how many are needed, and the
passphrase field stays, with the sentence that a passphrase is never on a sheet. The screens ship no word list:
they follow the service's answers (`shares_too_few` after a valid sheet means "read, more needed"; the browser
wallet asks its own core). The browser wallet cannot show a set a second time (each call makes a new set), so it
drops the sheets when the tab is hidden and asks for a new set. Settings has "Check your sheets" beside "Check your
recovery words", for wallets with recovery words; because a browser session may check sheets only while a new
wallet's backup is unchecked (finding R-11), it answers with a pointer to `ltr-wallet-cli check-sheets` once the
backup is checked.

**When a sheet is refused** the answer names the problem (`error.data.reason`, docs/RPC.md, "Error reasons"),
with the sheet's number in the order given (`share`) and, for a word, its position (`position`):
`share_unknown_word` (a word not on the sheets' list), `share_length` (`words`: a sheet has 33 words),
`share_checksum` (a word is wrong or two are swapped: the checksum detects any three wrong words),
`share_invalid` (it passes its checksum but is not well formed), `shares_mixed_sets` (a sheet of another set:
its first two words differ), `share_duplicate` (`first`: the same sheet twice), `shares_too_few` and
`shares_too_many` (`needed`, `got`), `shares_groups` (a set of several groups given without the groups it
needs), `shares_digest` (the sheets pass every check but do not combine: one was altered or is not from this
set), `shares_not_wallet` (`bytes`: the set holds a secret that is not 32 bytes), `shares_iteration_exponent`
(`exponent`, `max`: a set made by another tool that is slower to read than this wallet allows; see above) and
`split_parameters`
(`threshold`, `count`, `max`). `no_recovery_words` refuses both methods in a multisig or watch-only wallet.

**Recovery without Lataris software.** On an offline computer: combine the sheets with any SLIP-39 tool that
shows the master secret in hexadecimal, for example the reference implementation's `shamir recover` command
(python-shamir-mnemonic), with an empty passphrase. Turn the 64 hexadecimal digits into 24 words with any BIP39
tool that accepts entropy (English list): those are the recovery words, and with them (and the recovery
passphrase, if one was set) the wallet restores like any other. The independent check
`scripts/vectors/split_ref.py` holds the same steps in plain Python.

### Animated QR codes for PSLTs
An unsigned PSLT is a few hundred bytes; a signed P2PQH input adds an ML-DSA-65 signature and key (about
5 KB). That is too much for one QR code, so a PSLT travels as frames shown one after another (SPEC [WAL-10]):
```
LTRP/<seq>/<total>/<checksum8>/<base32 payload>
```
A frame of the default 300 bytes is about 500 characters, all in the QR alphanumeric set (the most compact
QR text mode). The reader takes frames in any order and skips copies; it
refuses a frame of another PSLT (another count or checksum) and one that differs from a copy it already has;
the PSLT is joined once every frame is in, and refused unless the SHA-256 checksum over all of it matches.
A reader, the web wallet's included, holds at most 1 MiB of payload and refuses a frame past that.
The joined PSLT is then reviewed like any other before signing ([WAL-4]).

- Web wallet: "Move a payment" (`/transfer`, from Settings or "Sign on another device" on Send's review)
  shows a PSLT as an animated QR code (a frame every 0.4 s; Pause, Previous and Next; paused from the start
  when the system asks for reduced motion) and reads one with the camera (`getUserMedia`; the browser's
  `BarcodeDetector` where there is one, otherwise ZXing's pure-JavaScript decoder, `@zxing/library`,
  loaded only then; it needs neither WebAssembly nor a looser Content-Security-Policy), showing how many
  frames are read, or from pasted frames or base64. The camera goes off when the reader closes, also when
  it closes while the browser is still asking for permission; a set of frames the service refuses is
  dropped and the reason shown, and reading starts again. The service joins and checks the frames
  (`decodepsltframes`); the page then shows every output as this wallet judges it from its own keys
  ("Pays" for one that leaves the wallet, "To this wallet", "Change to this wallet"), never by the roles in
  the PSLT, which its maker wrote, and the wallet's [WAL-4] warnings (an output labelled change that does
  not pay this wallet, a fee rate above 1,000 units/vB, a fee larger than the amount sent). It offers to
  sign or send the PSLT only when there are none. The camera
  needs a secure context: `http://127.0.0.1` is one, a non-loopback `--allow-host` name over plain HTTP is
  not, and there only pasting works.
- CLI, offline: `ltr-wallet-cli frames encode <pslt|->` prints one frame per line; `frames decode` reads
  frames from standard input (any order) and prints the PSLT.

A bump ([POL-6], review finding R-10) keeps the payment's coins, lock time and payments. The higher fee
comes out of its change; if the change is too small, the largest confirmed coins are added, never an
unconfirmed one. Change that would fall below the dust limit goes to the fee. Without `fee_rate` it uses
the node's estimate, but at least a quarter (and at least 1 unit/vB) above the payment's current rate.
It is refused for a payment that is no longer pending, one the wallet did not pay all of, and one whose
outputs a later pending payment spends. The node keeps one of the two; the wallet marks the old one
dropped. A payment the wallet received cannot be replaced by it; `cpfp` instead spends the wallet's
largest output of it to a new change address, with a fee that brings parent and child together to the
rate (by default the estimate, at least a quarter above the parent's own rate). In the web wallet a
pending payment's page offers "Speed it up" for either.

Transactions the wallet builds:
- send change to the first change address after the highest used one, so transactions that are built but
  never broadcast (a cancelled review, an abandoned PSLT) cannot push later change beyond the gap ([WAL-5])
- are version 2, with `lock_time` = the synced height (against fee sniping) and sequence `0xFFFFFFFE`
- have inputs and outputs in random order
- take coins by branch-and-bound selection, which avoids change when an exact match exists
- are sized from full-size dummy witnesses, so the fee rate is met exactly once signed

Error codes:

| Code | Meaning |
|---|---|
| -4 | wallet error (for example watch-only, or already loaded) |
| -5 | bad address |
| -6 | insufficient funds |
| -8 | bad parameter or mnemonic |
| -13 | unlock needed |
| -14 | wrong password |
| -18 | no wallet loaded |
| -50 | the fee is above the wallet's fee cap |
| -51 | an output is worth less than spending it would cost, and that was not confirmed |
| -52 | too many wrong passwords in a row: try again after the wait the message names (see "Password attempts") |

Node rejections pass through with the node's code, for example -26. An error a person can meet also has
`error.data.reason`, a stable name the web wallet words in the reader's language (docs/RPC.md, "Error reasons").

### Signing messages
`signmessage` (CLI: `message sign <address> <message|->`, web: Settings, "Sign or verify a message") signs a text
with the key of one of the wallet's addresses, SPEC [WAL-11]: ML-DSA-65 under its own context
`"LATARIS/msg/v1"`, over `TaggedHash("LTR/message", magic ‖ message)`, so the signature is valid on one network
only and never as a transaction signature. The text is versioned base64 of `0x01 ‖ public key ‖ signature`
(7,016 characters). `verifymessage` (CLI: `message verify <address> <signature> <message|->`, offline; the web
page; the node's RPC) checks that the public key hashes to the address and that the signature verifies.

- Every byte counts: a trailing space or line end makes a different message. From a shell, pass the message
  with `printf '%s' "$text" |` and `-`, not `echo`, which adds a line end.
- A valid signature shows that the key of the address signed the text. It does not show who holds the key,
  nor when it signed, and anyone can copy it: sign the other side's challenge, or a date.
- The signature contains the address's public key, which otherwise stays hidden until its coins are spent.
  Should ML-DSA ever be broken, such a key is exposed early: prefer an address you do not keep coins on.
- Multisig and watch-only wallets cannot sign. At most 65,536 bytes.

### Wallet health
`getwallethealth` (CLI `health`, web: the Overview's "Wallet health" card) lists what the service can check
now. **A health check is not a guarantee**: it covers only these, and finding nothing does not make the wallet
safe. The web wallet's card shows the findings, when the recovery words were last checked, the payments
unconfirmed for over a day and the reorganisations of the last 7 days, and says that the checks cover only
what the wallet can see now (it does not show the service's `note`, the key counts or the webhook counts).

| Check | What it reports |
|---|---|
| Backup | when the recovery words last matched: a right `checkrecoverywords` or `checkrecoverysheets` answer or a `testrestore` that matches (from the words or from sheets) records the time; otherwise "never". A reminder after 90 days. It cannot know whether the paper is still where you keep it |
| Keys left | unused receive and change keys; an HD wallet derives more when unlocked, a watch-only or multisig wallet has only the keys it was given (the `getwalletinfo` warning below 100) |
| Waiting payments | payments not in a block for more than 24 hours: since the wallet first saw them, or since a reorganisation took them out of a block. For the wallet's own payments it suggests `bumpfee` or `cpfp`; for incoming ones `cpfp` (only the sender can replace them). `over_24h` marks each `outgoing`. Not reported while the wallet is not up to date with the node, when "pending" may only mean "not synced yet" |
| Webhooks | events given up on (`webhooks/failed/`), and whether delivery is failing now; counts only, never the address or error text |
| Reorganisations | wallet events of the last 7 days |
| Node | `in_touch` only once a sync has brought the wallet to the node's tip since the service started and none has failed since (`last_synced`, Unix seconds). A finding while no sync has finished yet, while the wallet is behind the node (`node_height` is read when each sync starts, so a long catch-up shows as "block X of N"), or when the last sync failed |

### Exporting the history
`exporttransactions` returns the history as CSV (RFC 4180, CRLF line ends, UTF-8), newest first, dropped
transactions left out. The CLI writes it to a new file only (`export-transactions <file>`, mode 0600, never
over an existing file; `-` prints it); the web History page offers "Download as CSV". The two files start
with a UTF-8 byte order mark (U+FEFF), so a spreadsheet that guesses the encoding (Excel opening a `.csv`)
shows labels such as "Miete März" as written; the RPC text and `-` have none. A script reading a file should
skip the mark (Python: `encoding="utf-8-sig"`). Columns, in this order:

| Column | Contents |
|---|---|
| `time` | when the wallet first saw the transaction, UTC, `YYYY-MM-DDTHH:MM:SSZ` |
| `txid` | |
| `kind` | `receive`, `send`, `self` (to the wallet's own addresses) or `mined` |
| `amount` | the change in the balance without the fee, in LTR with 8 decimals, exact (`-1.50000000`) |
| `fee` | the fee this wallet paid, LTR; empty when it paid none |
| `confirmations` | at the time of the export; 0 while pending |
| `label` | the transaction's label, else that of the first listed address with one |
| `address` | where a payment went, or which of the wallet's addresses received; several separated by spaces |

Text cells are always quoted. A cell that would start with `=`, `+`, `-`, `@`, a tab or a line break (or their
full-width forms) starts with an apostrophe, so a spreadsheet does not run a label as a formula. Numbers are
not quoted. The balance changed by `amount - fee`.

### Reorganisation notices
When a sync rolls back blocks that held this wallet's transactions (a reorganisation), the wallet records an
event in the same write as the rollback: when, the last shared height, how many blocks, and each transaction
with the height it had. A rescan records none. `listwalletevents` (CLI `events`) lists them; the web Overview
shows a notice for each of the last 7 days, with where each transaction stands now (back in a block, waiting,
or dropped). Up to 1,000 are kept. An event this version cannot read (a kind added by a later version, or a
damaged row) is skipped with a warning and kept as it is; it never stops the wallet from opening. A
transaction taken out of the chain may confirm again or never: until it has many confirmations, treat a
payment as reversible.

### Rescue drill
`ltr-wallet-cli rescue-drill <txid>:<vout>` (stop `ltr-walletd` first; needs the password) prints, for one coin
of an HD wallet on **regtest or testnet**, the data of the draft hash-preimage rescue (ADR 0015,
`docs/lips/draft-rescue.md`): the coin's key path and ξ, the key `KeyGen(ξ)` (checked against the coin), an
unsigned spend of the coin back to its address with the reveal output `"LTRX" ‖ u32le(0) ‖ u8(0) ‖ ξ`, the
commitment `TaggedHash("LTR/rescue", ξ ‖ outpoint ‖ txid)` and its output `"LTRR" ‖ C`. It first checks the
functions it uses against `testdata/wallet/rescue.json` (made by `scripts/vectors/rescue_ref.py`) and says how
many cases agree. It signs, stores and broadcasts nothing.

- **The rule is dormant**: it is a draft, not part of consensus on any network, and may change or never be
  adopted.
- **Revealing ξ gives the coin away**: ξ is the seed of the coin's secret key. The command refuses main; never
  show anyone the ξ of a coin of value.

### Savings (hybrid, regtest only)
A savings account holds coins in P2SLH (`0x03`, SLH-DSA-SHA2-128s) or hybrid (`0x04`, ML-DSA-65 **and**
SLH-DSA, both signatures required) outputs, ADR 0016. A hybrid coin stays safe while either scheme holds,
which is why the wallet recommends it.

- **Regtest only.** These outputs are active only where `slh_dsa_activation` is set: regtest today. On devnet
  and main every savings method is refused (-8) with the reason, and no savings key is derived or watched.
- **A wait after the height.** On a network that activates them at a later height, the wallet hands out savings
  locks, pays savings addresses and keeps change in savings only from a number of blocks after it (1,440 on main,
  2,880 on the testnet, about a day each; none on regtest). Below the height such an output is anyone-can-spend, so
  without the wait a short reorganisation across the height could take a new one. A savings coin the wallet already
  holds can be spent during the wait; its change goes to an ordinary address.
- **New code.** The SLH-DSA half uses RustCrypto `slh-dsa` 0.2.0, a new implementation. Not for real funds.
- **Keys** (SPEC [WAL-12]): from the same 24 words, at `m/205'/coin'/2'/chain'/index'` (hybrid; its ML-DSA half
  at `m/204'/coin'/2'/chain'/index'`) and `m/205'/coin'/3'/chain'/index'` (P2SLH). A restore finds savings
  coins within 5 unused keys per kind and chain. A watch-only wallet has none.
- **Savings addresses, only where active** (ADR 0020, option A; SPEC [ADDR-1]). A savings lock's address
  carries its version in the Bech32m data part under the network's usual prefix: `rlt1y…` (hybrid, version 4)
  and `rlt1r…` (P2SLH, version 3) on regtest, next to `rlt1p…` (P2PQH) and `rlt1z…` (P2PQMS). Same length,
  QR size and checksum as an ordinary address; only the fourth character tells the kind, so the wallet says
  it (`validateaddress`: `kind`, `savings`). `getsavingslock` shows the address with the lock's version,
  program and hex encoding; `getnewaddress` with `kind` hands out a new one. Another wallet pays it with
  `send`, `sendmany` or `createpslt` like any address, with the kind's dust limit: at least 6,000 units for
  P2SLH and 10,000 for hybrid ([POL-3]); less is refused (-8) with the limit. Labels, `listunspent` and
  `decodepslt` show savings addresses too.
- **Refused where not active.** On devnet and main (no activation height, ADR 0016: whether and when is not
  decided) a savings address is not valid: `validateaddress` answers `valid: false` with "savings
  address (version 4) refused: savings outputs are not active on main for this software", and `send`,
  `createpslt`, `setlabel` and `getnewaddress` with a savings `kind` refuse it. The wallet hands none out
  there. Payment links and invoices ([WAL-8]), the message signer ([WAL-11]), and the node, explorer,
  faucet, miner and pool do not take savings addresses on any network yet: whether they should is open
  (ADR 0020, "Not decided" 6).
- **Restore gap.** A restore finds savings coins within 5 unused keys per kind and chain: each savings address
  handed out and not paid uses one. Hand out a few at a time (`getsavingslock` reuses the unpaid one); whether
  the gap should be larger now that payers get savings addresses is open (ADR 0020, "Not decided" 5).
- **Kept apart.** Savings coins are not in `getbalances`' ordinary fields nor in `getwalletinfo`'s balances;
  `getbalances.savings` and `getsavingsinfo.balances` count them. Coin selection never adds one unless the
  payment says `include_savings`; naming one in `inputs` spends it. When a payment spends a savings coin, its
  change goes to a hybrid change lock, so savings stay savings. Fee bumps and child payments (CPFP) never add a
  savings coin. A fee bump of a savings spend keeps its change in savings too (a new change output goes to a
  hybrid change lock), and change below the hybrid dust limit goes to the fee rather than make an output
  nodes refuse ([POL-3]).
- **Named only where active.** `listunspent` and `decodepslt` (and the CLI's signing review) call a version
  3 or 4 lock `p2slh` or `hybrid`, and give its address, only where these outputs are active, for a PSLT of this service's own
  network. On devnet and main such an output is `reserved`: anyone-can-spend by consensus ([LOCK-5]), not a
  savings lock. On a network with a later activation height, "active" is judged for the next block, without the wait
  after which savings addresses are accepted (docs/RPC.md, "Savings outputs"); a wallet that
  follows no chain (an offline signer) cannot know the height was reached and shows such outputs as `reserved`,
  while it still signs the savings inputs of its own keys. Where they are not active, or the wallet cannot tell, an
  output to one of the wallet's own savings keys counts as leaving the wallet, and `notices` (the CLI: a line
  "Note:" before it asks) says that anybody could take it before the height. An offline signer sees its real
  savings change that way too, after the height: check the height on a computer that follows the chain.
- **Sizes.** One signed input weighs 8,053 WU (P2SLH: a 7,856-byte signature) or 13,320 WU (hybrid), against
  5,428 for P2PQH; the wallet sizes fees on the full signatures. Wallet dust limits for new savings outputs:
  6,000 units (P2SLH) and 10,000 units (hybrid).

`migrate` moves every spendable ordinary coin, and P2SLH coins, to new hybrid locks of the wallet's own:

- `dry_run` is the default: it shows the plan (batches, coins, size, fee, amount arriving, the block from
  which each batch may be sent) and changes nothing. Coins worth less than spending them costs are left
  (`skipped_dust`); so are the coins of a batch whose output would be below the hybrid dust limit though each
  pays its own spend (`skipped_small`: fewer batches may move them); frozen coins and coins not yet
  confirmed or mature are left too and counted.
- **Privacy.** Each batch spends its coins together, so anyone watching the chain can link every address
  whose coins one batch spends to one wallet, and batches sent at about the same time look like one holder's.
  The plan says so (`privacy`). To keep groups of coins apart, freeze the others and migrate one group at a
  time, with time between the runs.
- `batches` splits the coins (largest first, dealt in turn) into that many transactions, each paying its own
  hybrid lock, more if one would exceed the standard size; `spacing_blocks` puts that many blocks between
  them. A run sends the batches due now and keeps the rest as the **migration in progress** (in
  `wallet.redb`). A locked wallet cannot sign later batches on its own: run `migrate` again when the next one
  is due (the plan then continues the schedule), or `cancel` it. A run is checked against the fee cap like a
  payment.
- A run that sends nothing (a broadcast refused, a signing error) leaves no migration in progress, so the next
  run uses the `batches` and `spacing_blocks` it is given. The new hybrid locks of batches that did not go
  out are given back, so the next run pays the same ones and a failed run cannot push savings beyond the
  restore gap of 5 unused keys (unless a lock was handed out in between, which is then kept).

```sh
ltr-wallet-cli --network regtest call getsavingslock hybrid
# By position: dry_run, fee_rate, batches, spacing_blocks.
ltr-wallet-cli --network regtest call migrate true 2 3 144    # the plan; changes nothing
ltr-wallet-cli --network regtest call migrate false 2 3 144   # sends the first batch (wallet unlocked)
```

A run given `expect_batches` (the coins of each batch, as the dry run listed them) executes that plan or
nothing: if the plan computed at the run differs (coins arrived, were spent or frozen, or another rate), it is
refused with "the plan changed" (-8) and sends nothing. The web wallet's run passes the plan it showed.

The web wallet's **Savings** page (titled "Savings", without the notice above) shows the savings balance, the
lock to receive into, the migration dry run and table with its privacy note, a run (with the password when the wallet is
locked) and the migration in progress with a Cancel button. On devnet and main it shows only that savings
are not active on that network yet (or that a watch-only wallet has none). On the **Send** page, a savings coin ticked under "Choose coins" counts towards what can be
sent: with coins chosen, the amount is checked against what they hold (plus the ordinary balance when other
coins may be added), not against the ordinary balance alone.

### Vaults (testnet and regtest)
A vault holds coins in a policy-tree output (`0x05`, ADR 0019, LIP-2) under terms the network enforces
(SPEC [WAL-15]). Two kinds:

- **Locked until a date** (`locked`): one leaf with the owner's key and an absolute lock at `unlock_height`.
  Only the owner spends, and only once the chain has reached that height ([TX-8]). Nobody spends earlier,
  the owner included. The web wallet takes a date and turns it into a height at the network's block interval
  (`block_seconds`); the day it opens may differ a little.
- **Recovery key** (`recovery`): a leaf with the owner's key and no lock, and a leaf with someone else's
  recovery key and a relative lock of `delay_blocks`. The owner spends at any time; the holder of the recovery
  key can claim a coin once it has not moved for `delay_blocks` blocks ([TX-9]: confirmed at `c`, spendable in
  block `c + delay_blocks`; `claimable_from` is the tip from which the claim can be sent). The delay is 1 to
  65,535 blocks (about 45 days at one-minute blocks): a height-based relative lock has 16 bits. `renew` pays
  the coins back to the same vault, which restarts the wait; `close` pays them to an address.

A vault holds at least the policy-tree dust limit (6,000 units) plus the fee of spending its one coin by its
heaviest branch at twice the fee rate asked for (at least 1 unit/vB); a smaller amount could never be spent
and is refused (`vault_amount_too_small`, with `min_units`).

Two more mistakes are refused when a vault is made. A locked vault opens at most 15,779,520 blocks (30 years
with their leap days) from the tip (`vault_height_too_far`, with `max`): nobody can open it earlier, so a year or a height typed wrong would
keep the coins from their owner. A recovery vault does not take a recovery key of the same wallet
(`vault_recovery_key_own`, checked while the wallet is unlocked): nobody else could claim it. Terms of the other
kind (a `recovery_key` with `locked`, an `unlock_height` with `recovery`) are refused, not left out.

No vault is made while the wallet or its node is behind the chain (`wallet_not_synced`): a date becomes a height
counted from the tip the wallet knows. The Vaults page then offers no form and shows no dates.

**Vaults and shared wallets.** A shared (multisig) wallet has no vaults: it makes, follows and claims none, every
vault method is refused there (-8, reason `vaults_not_multisig`), `getvaultinfo` says so, and no vault key is
derived from its words. A wallet with vaults has no setup in turn: `importmultisigkeys`, `exportmultisigsetup`,
`recordsetupsaved` and `discardmultisigwallet` are refused (-4, reason `not_multisig`), and the keys it gives for a
shared wallet (`exportmultisigkeys`, account 1) are other keys than its vaults' (account 5). So one set of words can
serve both, each in its own wallet, and neither signs for the other's coins. Coins go between them as to any other
address: a vault can be closed to a shared wallet's address, and a shared wallet can pay a vault's.

**The one switch.** Vaults are open on regtest and the testnet. On main, every vault method is present and
refused (-8, reason `vaults_unavailable`) while `ltr_wallet::treevault::VAULTS_ON_MAIN` is `false`, and
`getvaultinfo` says so (`available: false`, `main_switch: false`); the web wallet's Vaults page shows the same
refusal. Turning vaults on for main is a change of that one constant, in a release. While it is off, a main wallet derives no memo key and reads no memo; the key is derived at the
first unlock after vaults are turned on.

**Vaults on the main network: the one-time scan.** While the switch is off, a main wallet does not follow
vaults: if the same words made a vault elsewhere (a wallet program where vaults were open), the funding
transaction is kept, because it spends the wallet's coins, but the vault is not learned, and payments into
it or renewals, which touch no ordinary coin, are not kept. In the release that turns the switch on, each
wallet makes up for this once:

- *When.* At the first sync after the first unlock with the switch on: the unlock derives the memo key, and
  the sync is where the wallet already reads blocks without holding up anything else. An unlock never waits
  for the node.
- *What.* First the memos of every transaction the wallet already keeps that spends its coins: every vault it
  owns is learned there, with no block read. Only if that finds a vault, the wallet reads again the blocks it
  synced before, from its first synced block, never below block **4,321** (the first block of the main
  network whose outputs can hold value: the genesis output is worth 0 and blocks 1 to 4,320 pay no
  subsidy, so no vault coin and no funding of one can be older), up to its tip. The blocks synced while
  the scan is under way are read again too: one of them can spend a vault coin the scan had not found yet.
- *How long.* A wallet that finds no vault reads no block: the scan ends in the same sync. A wallet with a
  vault reads each of those blocks once, about as long as a rescan over them; it reads up to 1,000 blocks per
  sync and `ltr-walletd` goes on at once until the end.
- *What goes on meanwhile.* Ordinary coins, balances, addresses and payments are not touched: the scan only
  adds vault transactions. A reorganisation below the block it has reached ends it (those blocks are synced
  again with the vault known).
- *After a crash.* Each block is committed with what it found and the next height (`treevault/scan` in the
  wallet database), so the scan goes on from there at the next sync, locked or not. It runs once: a wallet
  made or restored after the switch is on, or one that had synced no block yet, records it as done at once,
  and its own sync reads every memo.
- *How to see it.* `getwalletinfo` has `vault_scan`: `null` until it is recorded (always on the testnet and
  regtest, where vaults were never off, and on main while the switch is off); `{"state": "scanning", "from",
  "next", "end"}` while it runs (blocks `from` to `end - 1`, `next` the next one, `end` moving on with the
  wallet's tip; progress is `(next - from) / (end - from)`); `{"state": "done", "from"}` after. The log says when it starts and ends.
- *When the node does not have a block.* A pruned node keeps only the newest blocks. The scan stops at the first
  block the node does not give, `stopped_at` names it, and every sync tries again. Until it is done, coins may be
  missing from a vault, or be shown there although a block has spent them, so the Vaults page says that it is still
  being checked and why, and marks the amounts. A node that keeps every block ends the scan.
- *Not covered.* A watch-only wallet has no memo key: it learns a vault from its recovery sheet, and the
  import scans again from the sheet's height itself. A recovery key's holder likewise imports the sheet. The
  browser wallet offers no vaults and follows only its own addresses, so it has no scan. The Android app's
  light client runs the same scan through its own block source: the blocks it asks for again make the light
  client scan from that height with the vault's address added.

**Before you make a vault.** The rescue rule for a break of ML-DSA (ADR 0015, a dormant draft) covers the
keys of ordinary addresses only. `getvaultinfo`, `createvault` and `getvaultrecoverykey` answer with
`notice` (the sentence below) and `notice_code` (`vault_keys_not_rescuable`), and `ltr-wallet-cli call
createvault` and `call getvaultrecoverykey` print it first:

> The rescue rule for a break of ML-DSA-65 (ADR 0015) does not cover vault keys yet: if that signature
> scheme were ever broken, the coins in a vault, an inheritance vault included, would be frozen rather than
> rescued, while coins at ordinary addresses could be rescued once the rule is activated.

The web wallet says the same in the reader's language, chosen by `notice_code`, in both places: beside the plan of
a new vault, and above the button that shows this wallet's recovery key. Each has a box of its own, and neither the
vault nor the key is made until it is ticked. A notice with a code the page does not know is shown as the service
wrote it and confirmed the same way.

**Keys.** From the same 24 words, at `m/204'/coin'/5'/0'/index'` (the owner's key, one per vault) and
`m/204'/coin'/5'/1'/index'` (recovery keys this wallet hands out). Account 5 is apart from every other key.
A recovery key is given as text (`getvaultrecoverykey`), `ltrkey1.<network>.<index>.<public key>.<check>`:
an address cannot be used, because it does not carry the public key. Its `fingerprint` (the
first 20 bytes of the key's SHA-256: 40 hex digits in ten groups of four) is shown on both sides, so that the owner and
the holder can compare all of it. Earlier versions showed the first 16 digits only, which are the same.

**Finding a vault again.**

- *From the words.* The funding transaction carries an encrypted 54-byte memo (SPEC [WAL-15]) with the vault's
  index and terms. A restore from the words, in the desktop app or with `ltr-walletd`, reads it from the wallet's own spends,
  so it finds every vault it funded, both kinds, with no file, and every coin anyone paid to one since. The Android app
  and the browser wallet show no vaults. A vault whose funding by `createvault` was never confirmed has no memo in the
  chain: coins paid to its address by hand are not found from the words, only from its recovery sheet. So the page
  shows no address before a block has held the vault's coins (`funded`), and says of a funding that was dropped
  (`funding_dropped`) that the vault holds nothing. The memo key is kept in the wallet database, so a locked wallet still
  recognises a vault; the owner's key is filled in at the next unlock.
- *The recovery sheet.* A recovery key's public key does not fit in a memo. For a recovery vault the wallet
  writes a recovery sheet: JSON with both leaves, the root and address, the terms, the height it was made at
  and a check code of 40 hex digits over all of it, which tells two sheets apart. It holds no secret key. `createvault` writes it to `vault-sheets/<file_name>` in the wallet
  directory before the funding is sent, and returns it with that path in `sheet.file`; `file_name` is
  `lataris-vault-<network>-<vault id>.json`, the whole 64-hex-digit id. The folder is made with mode 0700 and
  the file is created new with mode 0600 (on Unix), never through a link; a file already at that path is
  accepted only when it holds the same sheet, and anything else there is left as it is and refused. If the
  file cannot be written, the node cannot be reached or it refuses the funding, nothing is sent and the vault is
  forgotten. If the node's answer to the funding does not arrive, the funding may have been sent: the vault is kept,
  with its sheet, and the answer says so (`vault_funding_unknown`, with `vault` and `txid`); the vault's state shows
  the coins once the node has them. `getvaultsheet` gives the sheet again later. The page says plainly, before
  funding, that the recovery key can take the coins if they stay unmoved and that without the sheet it cannot
  find the vault, and asks for an acknowledgement; after funding it shows where the copy was written and
  offers Save and Print, and offers nothing else on the page until one of them has been used. A wallet
  restored from the words alone cannot write the sheet again (it lacks the recovery key's public key), and its
  page says so beside the vault: keep the saved copy apart from the wallet, and give the recovery key's holder one.
- *Import.* `importvaultsheet` checks the sheet (check code, root, address, network, leaves). An earlier version
  wrote only the first 16 digits of the check code: such a sheet opens, and `short_checksum` and the page say so,
  with the whole code beside it (`checksum`); `getvaultsheet` writes the sheet with all 40. It finds which of
  this wallet's keys it uses: the recovery key's holder imports it to claim (`role: recovery`), the owner's
  restored wallet to have the recovery leaf again (`role: owner`), and a sheet with neither key is refused
  (`vault_sheet_not_ours`) in a wallet with keys, or followed as `role: watch` in a watch-only wallet. When the
  vault's coins may be in blocks already scanned, the wallet scans again (`rescan_from`) from 1,440 blocks below
  the sheet's height: that height is the tip the vault was made at, and when the blocks up to it are replaced by
  others the funding can confirm below it. The node is asked for that block first: when it no longer has it, the
  import is refused (`blocks_missing`, with `height`) before anything is undone. The height is the sheet's word: a
  sheet with a very low one makes the wallet read the whole chain. So `dry_run` names the first block and the number
  of blocks, and above 43,200 blocks (`treevault::SHEET_SCAN_UNASKED`, 30 days) the import is refused
  (`vault_sheet_reads_far`, with `height` and `blocks`) until `confirmed_from` gives that first block; the web wallet
  asks with a box to tick. While the wallet reads those blocks again it is `rescanning`, its balance can be lower than
  it is, and the pages say so. A vault taken in from a sheet with a height that is too high is looked for again when
  its right sheet is imported, unless the wallet has already found the vault's funding itself: its own coins spent,
  with the vault's memo.
- *While blocks are read again.* After a rescan or an import the wallet keeps what it knew of its vaults: a
  transaction of a vault that was in a block counts as confirmed there until the wallet has read that block again. So a
  claim confirmed long ago raises no warning, and the owner can renew as before, and close to an address that is given:
  the wallet hands out none of its own until it is done. The mempool is looked at for spends of the vaults every 30
  seconds meanwhile, also in a wallet restored from its words and in one that knows a vault from its sheet only, as
  soon as it has read the vault's coins. So a new claim is seen, said, and can be answered, and a payment that lost its
  place to one counts as dropped.
- *Watch-only.* A watch-only wallet imports the sheet, follows the vault, and builds `spendvault` as an
  unsigned PSLT; the owner's wallet signs it with `signpslt` (vault inputs are signed with the owner's key), and
  `finalizepslt` sends it. The signer's review counts a vault input as the wallet's own exactly when its
  recovery words rebuild the leaf the input is spent by (the owner's key, or for a claim the recovery key), so
  `leaves_wallet` and `sent` include the vault's value and a close that pays someone else shows the whole
  vault leaving; it signs only those inputs. An output paying one of the wallet's own vaults (a renewal) is
  `mine: "vault"`. A watch-only wallet takes any sheet (it has no key to check one against), so in its own
  review an output paying a vault it follows is never `mine` and its value counts as leaving; a coin of such a
  vault spent by an input counts as the wallet's, so what leaves is never understated. An output labelled
  change that pays a vault, even one of the wallet's own, is refused as false change: a renewal pays its vault
  as a payment.
- *Kept apart.* Vault coins are not in the balances and coin selection never spends one; only `spendvault`
  does, and only confirmed coins (for a claim, those that have waited the delay). A transaction that moves
  none of the wallet's ordinary coins and only touches a vault (a renewal; the owner's funding as the recovery
  key's holder sees it) is listed with the vault (`txids`), not in the history. The recovery key's claim is the
  exception: the owner's history lists it, with `vault_claim` (what it took from the vault) and 0 received and sent.
- *Many coins.* Anyone can pay a vault's address. A spend takes the coins worth more than the fee of their own
  input, largest first, as many as fit in one standard transaction (weight 400,000; about 80 vault coins);
  `spendvault` reports `coins_left` (the same action again takes them) and `coins_uneconomic` (coins worth less than
  their fee at that rate, left in the vault).
- *Block rewards.* Anyone who mines a block can pay its reward to a vault's address, and until it matures ([BLK-10])
  a transaction that spends it is refused whole. A spend leaves such a coin where it is and counts it in
  `coins_immature`, so it never holds up a renewal, a close or a claim of the others; it is claimable only once it
  has both waited and matured (`claimable_from`), and `coins[].matures_from` is the tip from which it can be spent.
- *A spend that waits.* A renewal restarts the recovery key's delay when it is confirmed, not when it is sent, and
  `bumpfee` does not take a vault's spend. `spendvault` with `replace` takes the place of the vault's spends that wait
  for a block (`pending_spends`), at the rate asked for or as much above theirs as [POL-6] needs: the node is asked
  what they and everything built on them pay, so the plan names the fee it will take. The owner can replace any of
  them, a claim by the recovery key included, also one that spends other coins with the vault's, and can close where
  the first spend renewed; the holder of the recovery key only its own claims. Where nothing waits, the call is
  refused (`tx_already_confirmed`). The wallet's fee cap (`fee_too_high`) is checked in the dry run already, and
  `allow_high_fee` lifts it, so a claim at any fee can be answered; a run then needs `confirmed_fee`, because whoever
  sends a claim decides what outbidding it costs. While a spend waits, the web wallet offers the same buttons, its plan
  says that it replaces the waiting payment, and the owner's card of a recovery vault says that the recovery key's wait
  goes on until it is confirmed.
- *Several claims.* One replacement may evict 100 transactions ([POL-6]), the children of what it replaces included. So
  the claims are taken by the value of their coins, the largest first, as many as fit, and the fee is worked out for
  those only: a claim of a small coin at a high rate is left out when it would make saving the others dearer by more
  than a hundredth of what it adds. A transaction built on several claims is paid for once. Where one claim costs more
  than its coins are worth, those that share such a transaction with it are weighed with it, and as many as leave the
  most together are taken. What is left is reported (`claims_left`, `coins_left`), and the same call again, before a
  block or after it, goes on with the rest and leaves its own first answer in place. Claims that cost more to stop than
  their coins are worth, in whatever company, are counted apart (`claims_too_dear`); when there is nothing else to do
  the call is refused (`vault_claim_too_dear`, with `fee_units` and `total_units`).
- *Shown and sent.* A run given the plan's `fee` as `confirmed_fee` and its `total` as `confirmed_total` sends nothing
  when it would pay more by then (`vault_fee_rose`, with `fee_units`), or when a claim came in between: when it would
  take less, a spend waits that the plan did not know of, or no coins are left (`vault_spend_changed`, with
  `total_units`). The web wallet always gives both, and after such a refusal plans again as a replacement, shows the new
  amounts and says why nothing was sent.
- *A claim.* While the recovery key's claim waits for a block, the owner's card says that the coins are being taken and
  that renewing or closing now still keeps them. The Overview page says so too, and warns when the recovery key can
  claim, when a renewal still waits, and when no more than a quarter of a vault's wait is left. When it can claim only a
  part, the amount is named, and the date of the rest is still shown: coins that are left in the vault because they are
  worth less than their fee stay claimable, whatever is renewed. After the block the
  vault's state is "Claimed with the recovery key"; when the claim took only a part, the card gives its value instead.

```sh
# By position. createvault: kind, amount, unlock_height, delay_blocks, recovery_key, fee_rate, label, dry_run.
# spendvault: vault, action, address, fee_rate, dry_run, replace, allow_high_fee, confirmed_fee, confirmed_total.
# importvaultsheet: sheet, dry_run, confirmed_from. A missing value is null.
ltr-wallet-cli --network regtest call getvaultrecoverykey                     # on the heir's wallet (unlocked)
ltr-wallet-cli --network regtest call createvault locked 1 5000               # a dry run: the fee
ltr-wallet-cli --network regtest call createvault recovery 2 null 4320 'ltrkey1.regtest.0.…' null null false
ltr-wallet-cli --network regtest call getvaultsheet <vault id>                # save it; give the heir a copy
ltr-wallet-cli --network regtest call importvaultsheet - < lataris-vault-regtest-….json   # on the heir's wallet
ltr-wallet-cli --network regtest call spendvault <vault id> claim null null false
```

The web wallet's **Vaults** page (under Overview) lists each vault with its kind, this wallet's role, its
state, its terms with an approximate time, and what it holds; offers Close, Renew or Claim with a dry run
first, with the coins it leaves in the vault (`coins_left`, `coins_uneconomic`), a warning of the claims it does not
stop (`claims_left`, `claims_too_dear`) and, for a renewal that leaves coins, a warning that their wait did not restart and the recovery
key's holder can still claim them when it ends; makes a vault (a dry run with the fee and the terms in words, a block
with its approximate date or a wait with about how long it takes, the warning about its terms and the notice about
vault keys, each with a box to tick, then the password when the wallet is locked); sends what the dry run showed, for
its fee, its coins and to its address, or nothing; shows this wallet's recovery key, after the same notice; and imports
a sheet from a file or pasted text, after a question when that reads many blocks again. For a recovery vault it says to
renew before three quarters of the wait have passed: a renewal counts once a block confirms it, and the Overview page
warns from the same point on. It advises a new vault in place of one whose funding was dropped, and only once the
wallet has read every block.
Vaults are a desktop service feature: the browser wallet does not offer them, and the Android app, whose
wallet service has the same methods, does not show the page (it has not been tested on a phone). The page is
listed in the wallet's menu only where `getvaultinfo` answers `available: true`, so a wallet on the main
network, where vaults are refused, shows no entry for it.

### File stamps
A file stamp shows that a file existed by a block's time: a transaction carries the file's digest in its
data-carrier output (SPEC §4, ADR 0004; one per transaction, [POL-2]). Only the digest is written; the file
never leaves the machine, and the stamp says nothing about who made the file.

**Format (version 1).** The digest is the tagged hash of the file's bytes ([HASH-1]) under the tag `LTR/stamp`:

```
digest  = SHA256( SHA256("LTR/stamp") ‖ SHA256("LTR/stamp") ‖ file )        32 bytes
program = 4c 54 52 53 ("LTRS") ‖ 01 (version) ‖ digest                       37 bytes
output  = version 0 (data carrier), value 0, that program
```

A program is a stamp only if it is exactly 37 bytes, starts with `LTRS` and has version byte `01`; anything else
(another length, another version) is not one. The digest of an empty file is
`7e50df86ff91de8a8fa239161db96a67f07cd5ddee4972645ed4eb270b2c24da`, of the three bytes `abc`
`594fe0baba36c1979d61f960d3f7a9c93d23665cbe5b2e5e7086ea9f411cb4bc`; the full set of vectors, which the Rust
and TypeScript code are both checked against, is `testdata/wallet/stamp.json` (written and checked by
`python3 -I scripts/vectors/stamp_ref.py [--check]`). Anyone can work a digest out without Lataris software:

```
python3 -c 'import hashlib,sys; t=hashlib.sha256(b"LTR/stamp").digest(); print(hashlib.sha256(t+t+open(sys.argv[1],"rb").read()).hexdigest())' FILE
```

**Stamping.** `ltr-wallet-cli stamp FILE` reads the file, works out its digest and calls `sendstamp` on the
running wallet service, which builds, signs and sends the transaction like a payment: the wallet must be
unlocked, the fee cap and coin control apply (`--fee-rate`, `--coin`, `--add-coins`, `--max-fee-rate`,
`--max-fee`, `--allow-high-fee`), and the fee comes from the wallet's coins (the stamp output itself is worth
nothing). It prints the fee and the answer, with `txid`. Its `request_id` is by default `stamp:` and the first
58 hex digits of the digest, so stamping the same file again sends nothing and answers with the first
transaction (`repeated: true`, see "Paying once"); give `--request-id` to stamp it again on purpose. If that
first transaction is not in a block and the node refuses it again (it was replaced, cancelled or evicted;
`broadcast_error` in the answer), the command says the file may not be stamped, names `--request-id` and
exits 1. The same file with other options (another `--fee-rate`, for example) is refused under the
automatic `request_id`, with the same advice.

**Verifying.** `ltr-wallet-cli verify-stamp FILE` works the digest out again and looks for a transaction that
carries it. It prints `found, N confirmations` (with the transaction, its output, the block's height, hash and
time) and exits 0, or `not found` and exits 1; it exits 2 when the check could not be done (the file cannot be
read, the node or explorer cannot be reached or refuses, the node cannot look the transaction up, or the
given block is no longer on the active chain), so a script can tell "never stamped" from "not checked".
`found, 0 confirmations` (the transaction still waits for a block) also exits 0, but it does not yet prove a
time: `--min-confirmations N` exits 1 unless the stamp has at least N confirmations. `--json` prints `found`,
`enough` (found, with at least `min_confirmations`), `min_confirmations`, `digest`, `confirmations`, `stamp`
and `stamps` instead. A changed file, even by one byte, has another digest and is not found.

- From a node (the default; `--node-url`, `--node-cookie`): give `--txid`, the transaction `stamp` printed. A
  node finds a transaction by its id only while it is in the mempool, when the node runs with `--txindex`, or
  with `--blockhash` (the block that holds it). The transaction's bytes are checked here: its id and the
  stamp output. A block a reorganisation took off the active chain is refused (exit 2), never reported as
  found.
- From an explorer: `--explorer https://…` looks the digest up among every stamp the explorer has indexed
  (`/api/stamp/<digest>`, docs/EXPLORER.md), or, with `--txid`, checks that one transaction. Only `https://`
  is accepted, and plain `http://` to this machine. The explorer's "Verify a file" page does the same in a
  browser. An explorer's answer is only as good as that explorer: the command takes its transaction,
  block and confirmations as given. For an independent check, ask your own node with `--txid`.

The earliest confirmed stamp is the one that counts; later ones of the same file add nothing.

### Swaps (LTR ↔ BTC; testnet and regtest)
The wallet service runs swaps for its wallet (docs/SWAPS.md): it asks makers for quotes, funds its own side
with a PSLT of its own (the policy-tree lock and the swap's 78-byte memo beside it), keeps every swap in
`wallet.redb` (swap rows, [WAL-13] kind 8, sealed when the database is encrypted), and steps open swaps on a
thread of its own: claims, refunds and fee bumps go out by themselves. The browser wallet runs none of this
and refuses these methods (-32601).

- **Bitcoin** is read from at least two Esplora servers of independent operators (`--swap-esplora`, twice or
  more), or from your own `bitcoind` (`--swap-bitcoind` with `--swap-bitcoind-auth-file`). Without either,
  swaps are not available (`getswapinfo` says why). `--swap-maker` adds a maker beside the built-in list;
  `--swap-step-secs` (default 20) is how often open swaps are stepped.
- **Keys.** While the wallet is unlocked the service holds every swap key (Bitcoin BIP84 account 7', Lataris
  `m/204'/coin'/4'/0'/n'`, secrets `m/206'/coin'/n'/j'`, all from the recovery words). When it locks, it keeps
  only the keys of the swaps still open, so they claim and refund while locked; it holds no seed and can derive
  no other key. Starting a swap and `restoreswaps` need an unlock; after a restart nothing runs that needs a
  key until the first unlock (pre-signed Bitcoin refunds still go out). With an encrypted database, swaps wait
  while the wallet is locked: their records are sealed with everything else.
- Other wallets do not show the swap's Bitcoin addresses (account 7' is not one they scan). Each maker sees
  this computer's IP address, the amounts and the swap's hashes.
- **Through Tor.** `--swap-proxy 127.0.0.1:9050` reaches the Bitcoin and Ethereum servers and the makers through
  that SOCKS5 proxy, each by its name (nothing is looked up here) and on a circuit of its own, so they see a Tor
  exit's address and two servers cannot link this wallet by it. A server on this computer (loopback), such as your own
  `bitcoind`, is asked directly. While the proxy does not answer, the others are not reached at all and the error says
  so: with a swap open, its claims and refunds wait too, so do not leave Tor off for long. `--node-url` and
  `--webhook-url` are not swaps and do not use it. A proxy that the environment names (`ALL_PROXY`) is used for
  neither the swaps nor the node.

| Method | Params | Result |
|---|---|---|
| `getswapinfo` | | `available`, `reason` (`main_network`, `not_active`, `no_bitcoin_sources`, `no_wallet`, `watch_only`), `network`, `bitcoin_network`, `btc_hrp`, `ethereum_network`, `pairs` (`id`: `btc`, `eth`, `usdc`; `available`; `reason`, an Ethereum pair's own: `no_ethereum_sources`, `no_ethereum_deployment`, `ethereum_unreachable`), `makers` (`name`, `url`, `source`: `list` or `added`), `locked`, `encrypted_db`, `restore_note` (English, else null: this wallet was restored from its words and the search for its Bitcoin or Ethereum swaps is not complete yet, so one may be missing; or a stored swap was written by a newer version and cannot be read by this one, and which). Answers while an encrypted database is locked |
| `getswapquotes` | `direction` (`sell_ltr_for_btc`, `sell_btc_for_ltr`, `sell_ltr_for_eth`, `sell_eth_for_ltr`, `sell_ltr_for_usdc` or `sell_usdc_for_ltr`), `amount` (what you lock, as decimal text: LTR, BTC, ETH with at most 8 decimals, USDC with at most 6) | `quotes`, best first by what you get after both networks' fees: `maker`, `quote` (pass it to `startswap`), `pay`, `pay_fee`, `maker_locks`, `get_fee`, `get`, `rate` and `effective_rate` (LTR per BTC, ETH or USDC, before and after the fees), `min`, `max`, `expires`, `expires_in`; Ethereum pairs also `pay_decimals`, `get_decimals` and `gas_eth` (with USDC: the ETH the swap address needs for gas, beside the USDC). Each amount is exact decimal text with `_units` in 8 decimals (wei / 10^10, USDC base units × 100); `errors` (makers that gave none, and why) |
| `startswap` | `quote`, `maker_url`, `btc_address`? (selling LTR for BTC: where the claimed BTC goes; else the swap's own address in account 7'), `eth_address` (Ethereum pairs, required: your Ethereum address, where what the swap address receives is sent once the swap ends) | `id`, `state`: the terms are checked (both locks rebuilt), the swap stored and, selling LTR, the lock funded at once. Needs the wallet unlocked (-13) |
| `getswap` | `id` | the swap as the screens show it: `state`, `step` (1 your lock, 2 the maker's, 3 your claim), `next` (the next automatic action, or `send_deposit`, `unlock`, `confirm_amount`), `own_lock`, `maker_lock`, `claim`, `refund` (`chain`, `txid`, `confirmations`, `needed`), `refund_at`, `refund_in`, `refund_open`, `claim_window_in`, `fund_by`, `lock_by`, `deposit` (selling BTC: `address`, `at_least`, `received`; an Ethereum pair before its lock: the swap address, `at_least` and `received` in ETH, and selling USDC `token_at_least`, `token_received`), `payout_address`, `attention` (`code`, `detail`), `can_cancel`, `can_refund_now`, `can_confirm` (a swap found through the recovery words, whose `get` is the amount in the maker's lock: it is claimed only once `confirmswap` confirms it), `keys_in_memory`, `deposit_left` (Bitcoin pairs: `address`, `total`, `sweepable` with their `_units`, `held`: why some of it waits, `unconfirmed`, `needed_to_fund`, `swap_lock`, `swap_output` or `sweep_pending`), `can_sweep`; Ethereum pairs also `swap_address` and `sweep` (`to`, `txid`, `done`: sending what the swap address holds on to your Ethereum address, `next` `send_on` meanwhile) |
| `listswaps` | | every swap as `getswap` gives it, newest first |
| `cancelswap` | `id` | `state`: before your lock the swap is dropped; selling LTR after your lock and before the maker's, the LTR come back at once through the joint leaf, which the maker co-signs |
| `refundswap` | `id` | `state`: sends the refund now, once your lock's refund time has passed on its chain (the service would send it at its next step anyway); also from `claiming`, for a claim that never mined |
| `confirmswap` | `id`, `amount` (exactly the `get` that `getswap` shows, as decimal text) | `confirmed`: the amount. A swap rebuilt from the recovery words does not know the amount agreed on, so it claims the maker's lock, which reveals its secret, only for the amount confirmed here. Refused when nothing is waiting for a confirmation or when `amount` is not the amount in the lock now; needs the wallet unlocked (-13; a browser session: its own unlock, as `startswap`). Without it nothing is revealed and your own lock comes back at its refund time |
| `withdrawswap` | `id` | `state`: an ended Ethereum-pair swap whose claim or refund the contract could not pay (a paused token, a blocked address) holds the coins in `owed`; this withdraws them now, to the swap's address, before they are sent on (the service does it by itself and retries; `getswap` shows `can_withdraw` and `next` `withdraw` meanwhile) |
| `sweepswapdeposit` | `id`, `btc_address`, `fee_rate` (optional, sat/vB as a number or decimal text; default the Bitcoin servers' estimate for 6 blocks) | `txid`, `amount`, `fee` (with `_units`, satoshis), `sent`, `again`, `not_sent`: moves what a Bitcoin-pair swap's deposit address holds and the swap does not need (a deposit that came late or short, the funding's change, a refund, a claim paid there) to `btc_address`, an address of this network. All of it once the swap has ended; while it is open, never what a taker selling BTC has yet to lock, nor a coin its lock spends until that lock confirms (a lock that can no longer confirm frees them), nor an output of the swap's own claim, refund or refund child; only confirmed coins. Refused above 500 sat/vB, when the fee would pass 10 % of what is moved, when what is left is dust, and with the wallet locked (a browser session: only with its own unlock, as `startswap`). Stored in the swap's record before it is sent; called again, a sweep stored but never seen is sent again (`again`), not built anew. Old and restored swaps' deposits are found the same way, from their records; a deposit with no record is never spent (`restoreswaps` lists it). An Ethereum-pair swap sends its address's coins on by itself |
| `restoreswaps` | | `restored` (count), `deposits` (`address`, `value`, `attached`) and, `note` (English) when a Bitcoin server listed more for the swap addresses than is read or something no server gave (which server, and that a swap only it shows may be missing), when one Ethereum server shows a lock of this wallet that the others do not (the same words), or when the Ethereum servers do not answer: every swap rebuilt from the recovery words and the chains (design §4.4). Needs the wallet unlocked. The service does this once by itself, at the first unlock after its first scan of a wallet *restored from its words*, so such a wallet finds its swaps; if that failed or left something out it is made again after a minute, then after twice as long each time (at most 6 hours) while the wallet is unlocked, and `getswapinfo` has a `restore_note` until it is complete; a wallet made from new words never asks a Bitcoin server until a swap is open or `restoreswaps` is called (the scan sends 100 seed-derived deposit scripts, more if the wallet had swaps) |
| `addswapmaker` | `url` (`https://`, or `http://` on this computer), `name`? | the maker, pinned to the identity key it shows now |
| `removeswapmaker` | `url` | null |

## Payment requests
A payment request is a `lataris:` URI (SPEC [WAL-8]):
```
lataris:<address>?amount=<LTR>&label=<text>&message=<text>
```
Every parameter is optional. `amount` is a decimal of LTR with at most 8 decimals, read into integer
units (no floats, signs or exponents; more than zero, at most 21,000,000). `label` and `message` are
percent-encoded UTF-8 (`+` is a plus sign, not a space), at most 256 characters, without control or
text-direction characters (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069). A URI is at most 4,096
bytes. A link too long for a QR code (about 2,300 bytes) is still valid; the web wallet then shows the link
without a QR code. A parameter whose name starts with `req-` makes the URI invalid (this wallet
understands none); other unknown parameters are ignored. A parameter given twice is refused. The address
must be valid for the wallet's network: a URI for another network is refused, never "converted".
`ltr-wallet-cli parse-uri <uri>` shows what a URI asks for.

An **invoice** is a payment request the wallet keeps (`createinvoice`, `ltr-wallet-cli invoice new 1.5
--label Rent`). Each gets a fresh receive address that no other invoice uses; the Receive page's address
(`getreceiveaddress`) is never an invoice's either, so a payment to that address belongs to that invoice
alone. Invoices are stored in the wallet database (`wallet.redb`), not in the encrypted secrets file. Their
status is not stored: it is computed from the wallet's own transactions every time it is asked for, so it
follows a reorganisation and is the same after a restart.

| Status | Meaning |
|---|---|
| `unpaid` | nothing has paid the address, and the invoice has not expired |
| `pending` | payments in blocks do not make up the amount, and at least one payment is not in a block yet |
| `paid` | payments in blocks make up exactly the amount; `confirmations` is the fewest among the deepest of them that make it up |
| `overpaid` | payments in blocks make up more than the amount; `confirmations` as for `paid` |
| `underpaid` | every payment is in a block, and together they are less than the amount (`confirmations`: the fewest of them) |
| `expired` | nothing paid it before `expires` |

Only payments in blocks can make an invoice `paid`: a payment not in a block yet is never called paid.
Once payments in blocks make up the amount, one more payment to the address (anyone holding the link can
send one) does not take the invoice back to `pending`; it is counted in `received` and, until it is in a
block, in `unconfirmed`. `late` is true when something paid the invoice and the wallet first saw every
payment at or after `expires`, the second from which an unpaid invoice is `expired`. It is reported beside the status, never instead of it, so a dust payment after
expiry is `pending` or `underpaid` with `late`, never "paid". The web wallet shows it as, for example,
"Underpaid, after it expired".

Only transactions in the active chain or in the node's mempool count; a payment that a reorganisation
removes, or a replaced one, stops counting. "Paid" means paid with that many confirmations, as the
confirmation meter says it (ADR 0011): no number of confirmations is final. "First seen" is the wallet's
own clock: when it found the payment in the mempool, or the block's time if it first met it in a block (for
example while it was stopped). Several unpaid invoices in a row use up receive addresses: a restore from
the 24 words scans the [WAL-5] window past the last paid one (at least 20 by SPEC; `ltr-walletd` keeps
100), so a payment further on, after more unpaid invoices in a row than that, is found only after a
rescan with a larger window (`rescan` with `gap`, see "The address window"). A restore
does not bring back the invoices themselves; they live only in `wallet.redb`.

### After a restore
Invoices, and the record of which addresses were handed out, are not in the 24 words: a restored wallet
cannot know which unused addresses the old wallet gave to payers. So a wallet restored from its words
(`createwallet` with `mnemonic`, the web wallet's restore page, `ltr-wallet-cli restore`) works like this
(SPEC [WAL-8]):

- **No address until its scan is done.** It hands out no address (`getnewaddress`, `getreceiveaddress`,
  `createinvoice`, the Receive and Requests pages) until its first sync has brought it to the node's tip
  and looked at the node's mempool, at a time when the node has caught up with the network
  (`getblockchaininfo` says `initialblockdownload: false`: its tip is less than a day old). A node still
  in its initial block download, or started again after a long stop with an old tip, has not yet got
  the blocks with the old wallet's history, so the scan waits for it. Until then those calls are refused
  (-8) with a message saying so (a call made just as the scan reaches the tip waits up to a second for
  it, never for the rest of a long sync), and `getwalletinfo` shows `restore_scanning: true`. A scan cut short because a locked wallet could not
  extend its key pool (`gap_exceeded`) is not complete: unlock, and the rescan that follows completes it.
- **None from before the restore.** An address with history (any transaction the wallet knows of pays it)
  is never handed out, whatever the wallet's records say. And after the last receive address the scan
  found paid, the next 19 are skipped too: the old wallet may have handed them out for invoices nobody
  has paid yet. The first address the restored wallet hands out is the 20th after the last paid one, the
  last one a restore with the [WAL-5] window of 20 still scans, so a later restore finds a payment to it.
  `getwalletinfo`'s `pre_restore_receive_end` is the first index it hands out itself;
  `listreceiveaddresses` marks the older ones `pre_restore` (the web wallet: "from before the restore").
- **Old links pay ordinary receipts.** An invoice counts only payments to the address this wallet handed
  out for it. A payment to an address from before the restore (a late payment from an old link) is an
  ordinary receipt: it is in the balance and the history, marked `pre_restore_address` (the web wallet:
  "This pays an address from before this wallet was restored"), and never counts towards an invoice.
- **A payment you expect is missing?** The scan finds payments within the address window past the last
  paid address (100 addresses in `ltr-walletd`). If the old wallet handed out more than that in a row
  without being paid, look further: `ltr-wallet-cli rescan --gap 1000`, or in the web wallet Settings,
  "Look further for payments" (see "The address window"). Until that scan reaches the node's tip the
  wallet hands out no address (`rescanning: true`), so no new request lands on an address it may still
  find paid. A payment that scan finds at an index at or past `pre_restore_receive_end` is not marked
  `pre_restore_address`, although the old wallet handed that address out, and counts towards an invoice
  this wallet made on that address before the rescan.

What is not covered: an old invoice more than 19 addresses past the last paid one (more than 19 unpaid
invoices in a row before the restore) has an address the restored wallet can hand out again, and a late
payment to it would count towards the new request; such a payment is also beyond the restore window
anyway (see above). A wallet that was itself restored places its first request on the 20th address
after the last paid one, the last one a restore scans; if that request (or any later one) is never paid,
a later restore of the same words finds nothing there, starts at the same address and hands it out
again. So after a restore of a restored wallet, even one unpaid request of the restored wallet is not
covered: a late payment to it would count towards the new request. A wallet directory that
`ltr-wallet-cli restore` made in an earlier build (before it recorded the restore) keeps the old
behaviour; restore it again to get this one. Invoice numbers start again from 1, so a new invoice can have an old one's number:
a shop should key its records by address or by its own reference, not by number alone. A restore with a
`birth_height` above 0 does not see history before that height. A watch-only or multisig wallet made again
from its keys is not a restore in this sense and keeps the old behaviour. Still, make new requests after a
restore and tell payers that old links are no longer valid.

### Pay page
`ltr-walletd --pay-bind 127.0.0.1:47336 --pay-public-url https://pay.example.com` serves a checkout page a shop
links its customers to: a link signed with the pay key makes the order's invoice (one per reference, however
often it is opened) and shows its amount, address, payment link and state live. The webhooks below tell the
shop it is paid. Options, the link format, the page's API, the limits and the setup behind a reverse proxy are
in [PAY.md](PAY.md).

### Webhooks
`ltr-walletd --webhook-url <url>` posts an event to a server of yours (the receiver) whenever an invoice
changes, so a shop does not have to poll `listinvoices`:

- its `status`, `late` flag or amount `received` changes, including a change that takes something back:
  a reorganisation that removes the payment, or a payment not in a block yet that is dropped or replaced
  (type `invoice.status`);
- or only its `confirmations` cross a step of the confirmation meter (ADR 0011: about a minute, ten
  minutes and an hour of the network's work, so 1, 10 and 60 on main, 2, 20 and 120 on devnet, 1, 1 and 6
  on regtest), in either direction (type `invoice.confirmations`). No step is "final".

A new invoice that nobody has paid is not an event. The first time webhooks are turned on for a wallet,
the invoices that exist then are recorded as they stand (once the wallet has synced) and only later
changes are sent, not the wallet's history; an invoice made after that is reported from `unpaid`. An
encrypted wallet database ([WAL-13]) that is locked when the service starts shows no invoices, so they are
recorded at the first comparison after the unlock and its sync instead (an invoice made in the few seconds
between the unlock and that comparison counts as existing: its later changes are sent, not its creation). While
the service is stopped nothing is sent; the changes found when it starts again are. Invoices are compared
only as a finished, successful sync leaves the wallet: never half way through a reorganisation (a block
rolled back, its replacement still being fetched), so a reorganisation that puts the payment back in a
block sends nothing. While the node cannot be reached, no event is made, expiries included; the changes
follow the next successful sync. While the node answers but is behind the network ([PAY.md](PAY.md), "A node
that is catching up"), an event says what its blocks show, but none says `expired`, because a block that the
node lacks may have paid the invoice: an invoice that is still unpaid once the node has caught up is reported
as `expired` then. `webhooks/` belongs to
the wallet in the directory: if you put another wallet there (a restore after deleting `wallet.redb`), delete
`webhooks/` too, or its invoice numbers are compared with the old wallet's.

**Configuration.** The URL is set by the flag (or `LTR_WALLET_WEBHOOK_URL`) only: no API method sets it,
so neither a web page nor a browser session can send invoice data elsewhere. `http` and `https` only (TLS
checked against the Mozilla root store, `webpki-roots`), without a user name or password in the URL. A
loopback, private, link-local, shared (carrier-grade NAT), documentation or other reserved address is
refused, as is `localhost`, unless `--webhook-allow-private` (a receiver on the same machine or LAN). Plain
`http://` is allowed, but to anything other than a literal loopback or private address or `localhost` the
invoice (address, label, message, amounts, txids) and any token in the URL cross the network unencrypted:
the service then warns in its log at start and in `getwebhookinfo` (`warning`). Use `https://` for a
receiver on the internet; the signature still stops forged events either way. A host
name is resolved once per attempt and the connection goes to an address from that answer that passed the
check, so a second lookup cannot point it at a private address (DNS rebinding); the TLS certificate is
checked against the name. Redirects are never followed: any answer other than 2xx is a failure.
`--webhook-retry-ms` (default 5,000) is the wait before the first retry. `ltr-wallet-cli invoice webhooks`
shows how delivery stands; logs and `getwebhookinfo` show the URL's scheme, host and port, never its
path or query, so a token there is not written out.

**The request.** `POST <url>`, `Content-Type: application/json`, with these headers:

| Header | Value |
|---|---|
| `Lataris-Webhook-Id` | the event id, as in the body |
| `Lataris-Webhook-Timestamp` | Unix seconds when this attempt was sent |
| `Lataris-Webhook-Signature` | `v1=` and hex HMAC-SHA256, keyed with the secret's 64 characters as text, of `<timestamp>.<body>` |
| `Lataris-Webhook-Attempt` | 1 for the first attempt, then 2, 3, … |

```json
{
  "id": "3f9c0d1e2a4b5c6d-7-2-b81e64d20c9f7a35",
  "type": "invoice.status",
  "created": 1767225600,
  "network": "main",
  "sequence": 2,
  "undone": false,
  "confirmations": 1,
  "confirmations_needed": 10,
  "confirmed": false,
  "meter": { "stage": "small", "small": 1, "everyday": 10, "large": 60 },
  "previous": { "status": "pending", "late": false, "received_units": 150000000,
                "meter": { "stage": "seen", "small": 1, "everyday": 10, "large": 60 } },
  "invoice": { "id": 7, "status": "paid", "confirmations": 1, "…": "as getinvoice gives it" }
}
```

**Ship when `confirmed` is first true**, and the invoice's `amount_units` is the order's own amount (a link or an invoice
made for the order earlier may ask for less). `confirmed` is true when the invoice is `paid` or `overpaid` and its payments have
`confirmations_needed` confirmations: the meter's "everyday" step, 10 on main and 20 on the test network (1 on regtest,
or what `--regtest-confirmations` says). `status: "paid"` alone means one confirmation, which a reorganisation can still
take back. `confirmations` is how many there were when the change was found; an event comes at each step of the meter, not
at each block.

`invoice` is the invoice as `getinvoice` gave it when the change was found; `previous` is what the last
event said (for an invoice's first event, its state when it was made: `unpaid`); `undone` is true when the
change takes back something reported: less received (a payment not in a block was dropped or replaced),
less in blocks (a reorganisation took a payment out of one), fewer confirmation steps with as much in
blocks (the payment is in a newer block now), or `confirmed` true before and no longer (also when more is in blocks than
before: the payment in a newer block, and one more with it). A new payment alone never counts as undone: topping up an
`underpaid` invoice makes it `pending` (no steps) until the top-up is in a block, then `paid` (or still
`underpaid`) at the top-up's step. `sequence` counts this invoice's events from 1; `meter.stage` is `seen` (below the
first step), `small`, `everyday` or `large`. The id is an opaque text of at most 128 letters, digits and `-`:
compare it, do not take it apart. It holds a random part per wallet directory and one per start of the service, so a
new event never has the id of an older one, also when the service was started on an older copy of its wallet directory.
Such a service counts its invoices and their events from where the copy stood: `invoice.id` and `sequence` can come
again for another order (name an order by its `label` and address), and a change that was told after the copy was made
is told once more, under a new id.

**Delivery.** Each change is written to `webhooks/outbox/` (with what it reports) before the record of
what was reported is updated, so a crash between the two cannot make the next change reuse its id. These
files hold the whole body in plain text, also when the wallet database is encrypted ([WAL-13]).
Events are sent one at a time, each invoice's in order. A failure (no connection, a timeout, an answer
other than 2xx, a 4xx included) is retried after 5 s, then 10 s, 20 s and so on up to an hour between
attempts, with the same id and the same body (a new timestamp and signature each time); after 30 attempts
(about 20 hours at the default) the event is moved to `webhooks/failed/` and that invoice's next one goes.
While one invoice's event is being retried, other invoices' events still go: a receiver that refuses one
event (a 404 for an order it does not know, say) holds back only that invoice. Pending events survive a
restart or a crash. A connection gets 5 s to open, each read and write 10 s, and one attempt 20 s in all,
the DNS lookup and the TLS handshake included. Attempts are made one at a time, so a receiver that
does not answer delays the others by up to 20 s per attempt. At most 1,000 events wait: when
the outbox is full, a further change is not lost but sent as it then stands once there is room. Delivery
runs on its own threads: the sync never waits for the receiver. Delivery is **at least once**: an attempt
cut short by a stop, or an answer lost on the way back, is sent again, so receivers must ignore an id they
have already handled. Order holds per invoice: a newer event for an invoice is never sent before its
older ones are delivered or given up on, and an event given up on shows as a gap in the invoice's
`sequence`. Events for different invoices can arrive in any order.

**The secret.** `ltr-wallet-cli invoice webhook-secret` prints it (it is made on first use and kept in
`webhook.secret`, mode 0600); it is never logged. Anyone holding it can forge events. To replace it,
stop the service, delete the file, start it, and give the receiver the new one. The running service keeps
signing with the secret it started with: if the file is deleted or changed while it runs, `webhook-secret`
refuses (rather than show a key no event is signed with) until the service is restarted.

**Checking an event** (Python 3; the same steps in any language): check the signature over the raw body
before parsing it, refuse an old timestamp, and drop an id already handled. What to do with the event is the shop's rule:
`on_event` in [PAY.md, "When to ship"](PAY.md), which compares the invoice's `amount_units` with the order's own amount,
the network and the time, and decides each order once.

```python
import hashlib, hmac, json, time

SECRET = b"<the 64 characters from ltr-wallet-cli invoice webhook-secret>"

def handle(headers, raw_body: bytes, seen_ids: set) -> int:
    ts = headers["Lataris-Webhook-Timestamp"]
    sig = headers["Lataris-Webhook-Signature"].removeprefix("v1=")
    expected = hmac.new(SECRET, ts.encode() + b"." + raw_body, hashlib.sha256).hexdigest()
    if not hmac.compare_digest(sig, expected):
        return 401                      # not from this wallet
    if abs(time.time() - int(ts)) > 300:
        return 400                      # too old: a replay
    event = json.loads(raw_body)
    if event["id"] in seen_ids:
        return 200                      # already handled: say so, or it is retried
    on_event(event)                     # the shop's rule: PAY.md, "When to ship"
    seen_ids.add(event["id"])
    return 200
```

Answer 2xx quickly and do slow work afterwards: an answer that takes over 10 s counts as a failure and
the event is sent again.

## The web wallet
`ltr-walletd --web-dir apps/wallet-web/dist` also serves the web wallet on the same address and port as the
API. Build it with `scripts/heavy.sh pnpm --filter @ltr/wallet-web build`. Open it with the link
```sh
ltr-wallet-cli --network regtest weburl     # http://127.0.0.1:47534/#token=…
```
The link carries a sign-in token in its fragment (never sent in a request line or a `Referer`): random, made
by the service for this link (`websignin`), good for **one** sign-in within 10 minutes, and never the API
cookie, so it cannot reach the JSON-RPC API at `POST /`. The page sends it once to `POST /api/session`, then
removes it from the address bar. Until it is used, anyone who has it can sign in as you.

Pages: create (password, the 24 words, three of them checked: the wallet picks the three positions and the page
sends them with the password, `checkrecoverywords`. From the moment `createwallet` is sent until the three words
match, every route shows the flow, the lockup is not a link and the lock control is hidden, and back or a typed
address comes back to it. A wallet made from the page keeps a record in its own database that its words were never
checked, removed by the first check that passes; `getwalletinfo` shows it as `words_unchecked`. While it is there,
after a reload, a change of language or the app closed, every route shows the same flow from its first step: the
wallet password, then the same 24 words again (`revealmnemonic`, which a browser session may call only then), then
the check, then the overview. Clearing the site's storage changes nothing, since the record is the wallet's), restore (words, optional
passphrase; a restored wallet has nothing to check), unlock and lock, overview (balances, sync progress), receive (QR code of a `lataris:`
payment link with an optional amount, label and message, labelled addresses), payment requests (make one
with an amount, a label, a note and an expiry; its QR code, link and address in full; its status, live, with
the confirmation meter once paid; "after it expired" when every payment came late), send (an address, a contact, or a pasted payment link, which fills the
address and amount and shows its label and message; a link for another network or with a `req-` parameter is
refused and fills nothing; a link can also come in the page address, `/send?uri=lataris:…` as its last
parameter, written as it is or encoded as a whole with `encodeURIComponent`; the amount; the fee choice: fast, normal, slow or custom; then a review of the exact transaction, with the
password asked for there if the wallet is locked; it locks again right after signing), history and
transaction details, address book, settings (change password, check the written recovery words, labels
export and import, look further for payments after a restore with its progress, sign out; in the Android app also
"Unlock with fingerprint or face", whose button is then on the unlock page too), "Choose coins" and the fee and dust warnings on Send, the recovery card (its
restore test runs on the command line), and "Move a payment" (animated QR codes).

Everyday features of the pages (see "Send everything", "Cancelling a payment", "Searching the history" and
"Warnings about the address"): Send can pay **several recipients** in one payment (each address once: a second row
for the same address is refused, with its row named; at most 20), **send everything** to one address (the amount
field is replaced by what the wallet will compute, and the review shows it), **scan a QR code** of an address or a
payment link with the camera (the same reader as "Move a payment"; frames are read in the page and go nowhere), and
shows the **exact outputs of the PSLT to be signed** (the review is the decode of that PSLT, and the signed PSLT is
decoded again and compared before it is broadcast). A pending payment's page offers **Cancel this payment**
next to "Speed it up". History has a **search** (text, direction, dates, amounts) and the transaction page edits the
transaction's **label**. Create has the collapsed **Advanced: recovery passphrase**. Settings has **Appearance**
(follow the device, light or dark: kept in this browser, `ltr.theme` in `localStorage`, shown as a `scheme-light` or
`scheme-dark` class on the page) and **Open payment links with this wallet**, which registers the browser's
`web+lataris:` handler (`navigator.registerProtocolHandler`, to `/send?uri=%s`): a `web+lataris:` link is read like a
`lataris:` link in every way, and Send still shows it for checking. On the **test network** only (`devnet`), Overview
and Receive offer **Get test coins**, a link to `https://faucet.lataris.com/?address=<receive address>` in a new tab.

The browser never holds the wallet open for long, and once the words are checked it never sees them again (review
finding R-11). It can unlock for at most five minutes, so a left-open tab cannot spend for hours without the
password. Once checked, the words stay on the server: the settings page asks for three of them, at positions the
server picks, and learns only whether they match. One answer per challenge, so a session cannot use it to guess the
words one at a time. `ltr-wallet-cli revealmnemonic` shows them on the machine that runs the service.

R-11 has one opening, so that a creation cut short does not leave a person stuck: a browser session may call
`revealmnemonic` only while the wallet was made from the web wallet's page (`createwallet` from a browser session or
the app's page, not the command line) and its words have never been checked, and only with the right wallet
password, which counts against the same limit of wrong passwords as every other check. The answer is the words and
whether a recovery passphrase was set (`has_passphrase`), never the passphrase. Making split recovery words follows
the same rule (`WEB_SHEETS_RULE`): a browser session may make sheets (`splitrecoverywords`) only for such a wallet,
with the password. Checking sheets (`checkrecoverysheets`) is open to a browser session at any time, as checking the
words is: it needs the password, counted, and answers only whether the sheets given restore the wallet; a check
that passes ends the opening like a check of the words. The rule is in the wallet service,
where the page's method list is enforced (`bins/ltr-walletd/src/web.rs`, `WEB_REVEAL_RULE`), so the Android app's page
gets it through its bridge too. The record is written in the same database commit that creates the wallet and
removed by the first check that passes, from the page (`checkrecoverywords`) or the command line (`testrestore`).
A cosigner's shared wallet made from the page has the record too: it starts with the keys waiting for their wallet
(`multisig_keys_unchecked`), and `revealmnemonic`, `getrecoverychallenge` and `checkrecoverywords` answer for them
before the wallet exists. A restored, watch-only or coordinator's wallet, a wallet made from the command line, a wallet made by an older version,
and any wallet whose words were checked once never have it, so for them a browser session gets the same refusal as
before. In an encrypted database the record is sealed with the rest: while that is locked it cannot be read, and
the words are refused.

How the browser side is protected:

| Threat | Defence |
|---|---|
| Another local user or program | a sign-in token comes only from `websignin`, which needs the API cookie (mode 0600); it signs in once, within 10 minutes; without a session every web route answers 401 |
| A web page in your browser making requests to the wallet (CSRF) | every request under `/api`, reads included, needs the session cookie and an `X-CSRF-Token` header equal to the session's token; every state-changing one also an `Origin` equal to the wallet's own (`Sec-Fetch-Site`, when sent, must be `same-origin`); otherwise 403. The cookie is `HttpOnly; SameSite=Strict`, and named after the service's port (`ltr_wallet_session_<port>`) |
| A program on another port of this machine | browsers send a host's cookies to all its ports, so a page served on another port of 127.0.0.1 can hand the session cookie to its own server. The cookie alone gives nothing: the CSRF token is in the sign-in's answer only (never in `GET /api/session`), and the page keeps it in its own `sessionStorage`, which no other origin (another port included) can read, and a request without the token does not count as use of the session (it does not keep an idle one alive). A new tab signs in again; a page whose token the service refuses (401 or 403) goes back to the sign-in |
| DNS rebinding (a site whose name resolves to 127.0.0.1) | every request, the JSON-RPC API's too, must name `127.0.0.1`, `localhost`, `[::1]` (or the bind address) in `Host`; otherwise 421 |
| Clickjacking | `X-Frame-Options: DENY` and `frame-ancestors 'none'` |
| Script injection | CSP `default-src 'self'` with no inline scripts; React escapes all text |
| A stolen session | sessions live in memory: a restart ends them, and so do 8 idle hours or 12 hours after sign-in, whichever comes first (at most 32 at once). `Sign out` ends every browser session, not only its own; a new password (`changepassword`) ends every one but the session that set it (from the command line, every one) |
| A page trying many passwords | `/api/rpc` takes one call per request (a JSON-RPC batch is refused whole, -32600) and at most 1 MiB, read only once the session and its token are checked (the sign-in, read before any credential, at most 1 KiB). Only `createmultisig` and `importmultisigkeys`, which carry every cosigner's key bundle, take more: up to 64 MiB, of at most 262,144 JSON values, and only when the request says so before its body, in the header `x-ltr-method` with the method's name. Without the header a larger body is refused by its length, unread, and a body whose method is not the one named is refused. Such a body is read, and the shared-wallet methods run, one at a time for the whole service, so a page sending many at once makes the service hold one, and an upload that has not arrived two minutes after its turn began is given up (408); wrong passwords share the wallet's count with the command line (see "Password attempts") |
| The command line's unlock used from a browser | a browser session signs and spends (`signpslt`, `signmessage`, a `migrate` run, a `rescan` with `gap`), derives a loaded wallet's multisig keys (`exportmultisigkeys`) and adds a shared wallet's next addresses (`importmultisigkeys`) only with an unlock it made itself, with the password typed there. While the wallet is unlocked from the command line or by another browser session, `getwalletinfo` tells it the wallet is locked, so the page asks for the password; its unlock then replaces the other one (at most 5 minutes). A later unlock from the command line takes the browser's away again, and signing out locks a browser's unlock |
| Methods a page should not have | `/api/rpc` allows only the methods the pages use: not `stop`, `exportwatchkeys`, `encodewatchframes`, `importwatchkeys` (it takes a key for an index the wallet already has a key for, so a page could change which address the wallet hands out next), `sendmany`, `sendall`, `cancelpayment`, `revealmnemonic` and `splitrecoverywords` (but for their one opening: the words or sheets of a wallet made from the page, with the password, until they are first checked), `testrestore` or `websignin` (the last two that sign and send in one call, `sendall` and `cancelpayment`, because the page must show the exact PSLT before anything is signed; it builds them with `createsendallpslt` and `createcancelpslt`, which only build). It does allow `checkrecoverysheets` (with the password, counted; it answers only whether the sheets given restore the wallet, as `checkrecoverywords` answers for three words), `createwatchonly` and `decodewatchframes` (a watch-only wallet made from an offline phone's export, "Watch a wallet kept on an offline phone": public keys only, and only while no wallet is loaded), the shared-wallet methods under the rules of "Shared wallets" (`createmultisigkeys`, `discardmultisigkeys` and `createmultisig` only while no wallet is loaded, and `createmultisig` only as one of the cosigners, never a coordinator; `discardmultisigwallet` only with the password, and only for a shared wallet no payment ever reached; `exportmultisigkeys` and `importmultisigkeys` only with the session's own unlock; `exportmultisigsetup`, `recordsetupsaved`, `combinepslt` and `decodepslt`, which use no key), `listrecipients` (read only),  `signmessage` (needs the wallet unlocked; the page unlocks for that signature only), `verifymessage`, `getwallethealth` (webhook counts only), `exporttransactions`, `listwalletevents`, `getsavingsinfo`, `getsavingslock` and `migrate` (a run needs the wallet unlocked; the page unlocks for that run only), `getvaultinfo`, `createvault`, `spendvault`, `getvaultsheet`, `importvaultsheet` and `getvaultrecoverykey` (those that sign or read keys need the wallet unlocked; the page unlocks for that step only), and `rescan` (Settings, "Look further for payments": it moves no coin; only with `gap` and with the wallet unlocked, so a session without the password cannot make the wallet forget its synced blocks; a plain rescan is the command line's; the page unlocks the wallet for the scan and locks it again when the scan is done. An unlocked session can still rescan again and again, or keep a window of up to 5,000, as it could also spend) |
| A session left open, or taken over | unlocks from a browser last at most 5 minutes, and sending asks for the password when locked; the recovery words are never sent to a browser after creation, nor asked for in one but three at a time (the restore test is the command line's) |

The service still binds to loopback only. If it is bound elsewhere on purpose (a container network),
`--allow-host <name>` adds one accepted `Host` name (repeatable); every other name is still refused, and
`ltr-wallet-cli call --rpcconnect <address>` reaches it. The browser routes are `GET /api/session` (with the
token: `{network}`; 401 without a session, 403 without the token), `POST /api/session` (`{token}`: sign in; the
answer carries the session's CSRF token), `DELETE /api/session` (sign out) and `POST /api/rpc` (JSON-RPC, the
allowlist above). Every other `GET` serves the app.

Tests: Rust unit tests for host, origin and session checks (`a_session_ends_after_twelve_hours_however_busy_and_after_eight_idle`,
`signing_out_ends_every_session_and_a_password_change_every_other`), password attempts
(`attempts::tests`, `every_password_check_shares_one_count_of_wrong_passwords`), the unlock's origin
(`a_browser_signs_only_with_an_unlock_made_in_a_browser`) and the unlock timer
(`the_keys_leave_memory_at_the_unlock_deadline_without_any_request`); a process test (`tests/walletd.rs`,
`web_wallet_sessions_and_csrf`) for sign-in, CSRF, origin, host, the allowlist, `POST /` refusals (415, 403,
a plain 401), batches and body limits, the command line's unlock, wrong passwords from both sides and the
sessions a new password or a sign-out ends, over raw HTTP; another for invoices (paid exactly, under, over and
late, expired, a kill -9 restart and a reorganisation that removes the payment), and one for coin control,
the fee cap and dust warning at their exact boundaries, labels through the CLI and a restart (another
wallet's addresses held back unless asked for), the recovery card and restore test (refused to a browser),
and frames (shuffled, copied, missing, mixed); Vitest for amounts, payment links ([WAL-8], the same cases
as the Rust parser), frames (a vector shared with the Rust tests), the dust boundary and the camera's QR
decoder without `BarcodeDetector`; and Playwright
(`apps/wallet-web/e2e`) against a regtest node and three wallet services: every flow above in order,
a page on another origin trying `fetch` and form POSTs (refused, nothing changed), keyboard use, then
every page at phone size and in the dark scheme with axe and no overflow.

### Translations
The web wallet's text is in one English catalogue, `apps/wallet-web/src/i18n/en.ts` (keys `<file>.<words>`; the browser
wallet's screens are in `en-browser.ts`, spread into it), read through `t("key")` or `t("key", { name: value })` for text
with a `{name}` placeholder (`src/i18n/t.ts`). It ships in 13 languages: English and `es pt-BR fr de zh-CN ja it tr ko ru
ar sq`, one file each (`src/i18n/<code>.ts`, loaded on demand as its own chunk). The reader's language is the stored
choice (`ltr-locale`, the kit's `readStoredLocale`); the browser wallet starts in English and offers the browser's language
(the kit's offer bar, the region hint from this origin's `/api/region` only when the browser names nothing but English), the
desktop app takes the browser's language. The language menu is in Settings ("Appearance") and in the header; a change
remembers the choice and reloads, because text that modules compute when they load stays in the language they loaded
with (`main.tsx` loads the catalogue before it imports the app). Arabic reads right to left (`<html dir="rtl">`). To add a language:
1. Copy `en.ts` (and `en-browser.ts`) into `<code>.ts`, export it as `const <name>: Catalogue`, and translate every
   value. Keep every key and every `{placeholder}`; product names (Lataris, LTR, PSLT, P2SLH) stay as written.
2. Add it to `loaders` in `t.ts` and to the kit's locales.
3. Run `pnpm --filter @ltr/wallet-web test`: `i18n/catalogue.test.ts` fails if a catalogue lacks a key or a
   placeholder, if a key is unused, or if a JSX text node or a visible attribute (`aria-label`, `title`,
   `placeholder`, `alt`, and the components' `label`, `hint`, `caption`, `empty`, `submitText`, `detail`,
   `what`) is a string literal instead of `t(...)`. Text with no letter in it (punctuation, symbols, digits)
   may stay in the markup. Outside the markup, in any `.ts` or `.tsx` file, it also fails on a string or
   template literal that reads as words: two words in a row, or a word next to a template's gap
   (`about ${n} seconds`); the units LTR and vB do not count. A single word in a plain string outside the
   markup (`"Fee"` passed to a function) is not caught: that check is a heuristic, not a parser of meaning.

**Plurals.** A counted text is one key per plural category of the language (`Intl.PluralRules`): `common.n_blocks.one` and
`.other` in English, `.few` and `.many` more in Russian, all six in Arabic, `.other` only in Japanese, Chinese and Korean;
Spanish, French, Italian and Portuguese add `.many` (millions). `t("common.n_blocks", { count })` picks the variant of
the language for `count` and writes `{count}` as the language writes numbers. A counted text never builds a sentence from
a noun that the code picks with `=== 1`; where a sentence has a noun that must agree with a number, the number is a
`{count}` of that sentence's own key, and where it has several counts, each is a noun phrase of its own key
(`common.n_coins`, `common.n_batches`) put into the sentence. `i18n/catalogue.test.ts` fails when a language lacks a
category its rules can return.

**Errors.** `ltr-walletd` and the browser core name a failure by `error.data.reason` (docs/RPC.md, "Error reasons");
each reason has a sentence `err.<reason>` in every catalogue (`src/errorreason.ts`, which also says which figures the
sentence takes). The English message of the service is shown only for a failure with no reason, or a reason this
wallet does not know (a newer service), and as `{detail}` after the sentence of the few reasons that carry the node's or
a maker's own words (`tx_rejected`, `swap_node_refused`, `swap_source_unreachable`, `swap_refused`).

Not covered yet: a sentence that wraps a link or emphasis is split into several keys around it, dates are formatted the
same in every language, the shared components of `apps/ui-kit` (loading and copy texts, format helpers) keep their own
English, and the health findings and notices of `ltr-walletd` are matched by their English opening words (`health.ts`).

## The browser wallet
The browser wallet is this web wallet built with `VITE_WALLET_BACKEND=browser`, once per network:
`wallet.lataris.com` is main's (`VITE_WALLET_NETWORK=main`, `apps/wallet-web/dist-browser-main`, after
`scripts/build-wallet-wasm.sh --network main`) and `testnet-wallet.lataris.com` the testnet's
(`apps/wallet-web/dist-browser`, after `scripts/build-wallet-wasm.sh`). Each core is built for one network
(`crates/ltr-wallet-web`, `NETWORK`: the `main` feature, or `devnet` without it), has no argument that chooses
another, and refuses a vault, a wallet file or a wallet service of any other network; the build refuses a core of
the other network, and a release core built with the end-to-end tests' `test-net` feature. On main a wallet
service of another network is a misconfigured site: the wallet stays open and shows the service as unavailable
(the testnet's build treats it as a reset test network). Only the testnet's build offers the faucet and test
coins.

**Where the keys are.** The wallet core (`ltr-wallet` with `ltr-wallet-api`'s method bodies, as WebAssembly)
runs in a dedicated Web Worker. The page sends it operations and wallet calls (`src/backend/protocol.ts`) and
gets back results that never hold the seed, a key, the rows' key or a decrypted row. The password and the
words go in as bytes the worker wipes after the core copied them; the words come out only while a wallet is
being created (24 words, or sheets of split recovery words, then a check of three words or of the sheets,
then the password). A vault can be restored from sheets; the 24 words they give stay in the core. The page fetches the worker's script and
checks its SHA-384 against a constant in its own (SRI-checked) bundle, then starts it from a Blob URL through
the Trusted Types policy `lataris-vault`; the worker checks the core's wasm the same way.

**The vault.** IndexedDB `lataris-wallet`: the wallet file ([WAL-3]) and the [WAL-14] sealed rows, each
bound to the vault id, its row id and its write epoch, with the epoch row's sum over all rows checked on
every unlock. An older copy of one row, a deleted or injected row is refused ("restore from your recovery
words"). A copy of the whole browser profile taken at one moment is consistent and cannot be told apart here:
it costs a re-sync, and whoever holds it holds the ciphertext anyway (Argon2id at 64 MiB stands between it and
the keys). Every change is written in one transaction before the worker answers. `navigator.storage.persist()`
is asked on the person's tap; where the browser says no, a notice before the first receive address says the
recovery words are the backup and offers the wallet file. The wallet file can be saved at any time (Settings);
it can be guessed offline, so it is kept like the words.

**Auto-lock.** Signing locks after 5 minutes without use (1 to 60 in Settings) or 60 seconds hidden, and the
vault closes after 15 minutes hidden: the page reports use and visibility and locks at once on `pagehide`, and
the worker checks the deadlines itself before every message, on every resume and on every sync tick, taking
the larger of the wall clock's and the monotonic clock's elapsed time; while a restore or an import runs they
wait (its scan derives keys as it finds payments), and start again when it ends. The scan cannot keep them
waiting for long, whatever the wallet service answers: a request it does not answer within 60 seconds fails,
a wait it asks for (Retry-After) is cut to 30 seconds, and the whole scan ends after 20 minutes as a failed
restore (the old vault stays). Closing ends the worker, so nothing read
from the vault stays in memory. One tab holds the vault (Web Lock `lataris-vault`); another tab offers
"Use it here". Underneath, with or without Web Locks, the worker claims the vault's store for its tab before it
reads anything (an `owner` lease in `prefs`, renewed every 5 seconds, free 15 seconds after its tab is gone), and
every write it makes reads that claim in its own transaction and aborts when it is another tab's: a worker that
"Use it here" displaced writes nothing once the new tab's claim is in, closes its vault and shows the other-tab
screen. Without Web Locks the claim alone tells a second tab that the vault is open elsewhere.

**Password attempts.** Walletd's schedule ("Password attempts" above), with the count kept in the vault's
`guard` store and written before the key derivation runs, so a reload during an unlock has spent its try. The
store is read before any unlock, so it is plain: whoever can write this browser's storage can reset it. It
slows guessing in the page only.

**The chain.** The wallet service of `ltr-explorer` (docs/EXPLORER.md, "The wallet service"), same origin. It
sees the addresses the wallet asks about (as index keys) and never the words or the password. Every round
asks the history of the keys the wallet follows in shuffled batches of 100 to 200, fetches the transactions it
names and checks each against its txid. A restore asks a 5,000-address window from genesis until the service
has nothing more ("Restored N addresses, last used index K"); afterwards each round asks only the keys up to
the lookahead past the last used and the next index of each chain, so the service's key budget holds, and a key
that comes within reach later is asked from genesis. A payment to an address far past those that another device
on the same words handed out is found by the desktop wallet, or by restoring again. Fee rates are the service's;
with no estimate the wallet uses its floor, and it never signs below the floor. A finalized payment is sent
through the service and recorded only once the service accepted it.

**Answers that cannot be true.** The wallet refuses an answer of the service whole, keeps what it had and asks
again when it names a height of 500,000,000 or more (from there on a lock time is a time, [TX-8]), a
reorganisation at a height the wallet did not give as an anchor, a continued history that does not go on from
the last one, or more than 1,000,000 transactions in one round. A stored height above that limit is put
right when the wallet opens: its record of the synced blocks is dropped, the transactions at those heights
are pending, and the next sync asks about the chain again and puts them right. Keys, labels and payments stay.
A round that did not get every transaction in a block it was told of records nothing, so the next one asks for it
again. The first opening after an update to this version asks about the whole chain once.

**Forgot the password.** Restore with the words: first the words and passphrase typed are checked against the
old vault (each vault keeps a words check beside it in plain, HMAC-SHA256 under the seed of its id, which tells
nothing of the words; `Wallet::words_check`), and other words, or another passphrase, are refused ("These words and
passphrase are not this browser's wallet") with the old vault untouched. Then a new vault is made under a fresh
id and scanned; it must open with the new password before one transaction makes it the vault in use; only then a
second deletes the old one. A failure before the switch keeps the old vault. A vault made before words checks were
kept gets one at its next unlock; one replaced before that is kept in the browser's storage, not deleted, as its
words cannot be checked.

**Not here.** Invoices, savings, multisig, watch-only, coin control, message signing, transfer frames, the work
on top of a payment, database encryption, webhooks and "Look further for payments" stay with the desktop
wallet. Swaps run in the desktop and Android apps: the dashboard's Swap card names both and links to their download
page.

**Pinned builds.** A service worker serves only the files of the build it installed, each checked against the
SHA-384 built into it. At install it keeps each file with the headers the server sent. When one of the files is
missing from its cache (a browser may delete the site's Cache Storage and keep the worker, for example under
storage pressure), the worker fetches that file once more and uses it only if its SHA-384 is the pinned one;
otherwise the page does not load. In detail: the fetch bypasses the HTTP cache, refuses redirects, gives up
after 30 seconds and reads at most 4 MiB (the build fails on a larger file). The bytes are served, and put back
in the cache, only when the answer is a same-origin 200 that was not redirected and the SHA-384 of those bytes
equals the built-in one; the bytes hashed are the bytes served and cached. Unlike install, a repaired file keeps
no header from the network: the worker gives it the Content-Type of its extension and the wallet site's
security headers (Content-Security-Policy, Integrity-Policy, Permissions-Policy, the cross-origin, framing,
type-sniffing and referrer headers), built into it from `apps/wallet-web/src/sw/repair.ts`, which a test holds
to the site's Caddy templates. Anything else (no network, a time-out, another status, a redirect, a larger or
different body, a file that is not part of the build or whose type the worker does not know) is answered with a
504 and nothing is cached. Requests for the same missing file at the same time share one fetch. A file of
another build never matches, so a page is never assembled from two builds: if a newer release is already on the
site at that moment, the page stays closed until every wallet tab and window is closed; the new build then
starts, as for any service-worker update. Repairing a file never installs or activates a worker.
A new build is offered only when it is listed in the release's signed manifest (two
release keys); before the release keys exist every new build counts as unsigned. The manifest is three files
the site serves fresh (`Cache-Control: no-cache`): `/release/current.json` (`{"build": N, "version": "…"}`),
`/release/SHA256SUMS` (the SHA-256 of every file of the site, named by its path in the release's `web/`
folder: the worker takes the lines `wallet/sw.js` and `wallet/release/current.json` only, compares them with
the script and the notice it is served, and refuses a notice whose build number N, the commit's time, is below
its own: a signed older release is no update) and `/release/SHA256SUMS.<name>.sig`, one SSH signature (namespace `lataris-release`) per
maintainer of the embedded keys. `scripts/release.sh` writes the first two into `web/wallet/release/` and the
release carries a copy of the sums as `SHA256SUMS.wallet`, which the maintainers sign offline with the rest
of the release; `provision.sh` serves their signatures beside it (docs/RELEASE.md, "The browser wallet").
The page offers a new build only after this check, and switches to it on the user's tap; the browser also
activates a waiting worker, with neither, once no tab or window uses the old one. That check is of what the
server shows the running worker's own fetches; only the browser sees the script it installs, and a server can
send it another one. So Settings, "About", calls a build signed only by what its own worker can check: "This
build is a signed release" when the signed sums also list `wallet/build.json` with the hash of the `/build.json`
served now and that file names the running worker's build hash; otherwise, when the release is signed, "The
release this site serves is signed" with its version. The button to switch to a waiting worker says "Update",
never that it is signed: nothing in the page can check the waiting worker. A new or changed service worker
nobody asked for makes the open page warn "Don't enter your password; use the desktop app." and close the
vault, but this warning catches only some cases: not a first visit to a compromised site (that page runs the
server's code from the start), and not a server that sends the browser another worker than it shows the check
(`docs/THREAT_MODEL.md`, "Gaps and accepted risks").
The desktop app verifies its own downloads. The web wallet runs the code this site serves.

## Offline signing (watch-only online, keys offline)
These commands work in bash and zsh. Enter the password without echo:
`printf 'Wallet password: '; stty -echo; IFS= read -r LTR_WALLET_PASSWORD; stty echo; echo; export LTR_WALLET_PASSWORD`.

```sh
# Offline machine: create (or `restore`, reading the 24 words from stdin) and export public keys.
ltr-wallet-cli --network regtest --walletdir ~/signer create
ltr-wallet-cli --network regtest --walletdir ~/signer export-watch > keys.json   # 1,000 keys per chain

# Online machine: a watch-only service.
ltr-wallet-cli --network regtest call createwatchonly - < keys.json   # `-`: from standard input
# It scans the chain first: no address until `getwalletinfo` shows "rescanning": false. On a new regtest
# chain, mine one block for that.
ltr-wallet-cli --network regtest call createpslt '{"rlt1…": "3"}' > unsigned.json

# Offline: review and sign. `sign` prints what the PSLT pays before signing.
ltr-wallet-cli --network regtest --walletdir ~/signer sign <PSLT base64>   # shows what it really pays, asks y/N

# Online: broadcast.
ltr-wallet-cli --network regtest call finalizepslt <signed PSLT>
```

ML-DSA keys cannot be derived from public data (ADR 0008), so the watch-only wallet can hand out only
the addresses it was given. `getwalletinfo` shows `keys_left` and, below 100 on a chain, a warning naming
the index to export from. On the offline machine, export the next batch from that index and import it:

```sh
ltr-wallet-cli --network regtest --walletdir ~/signer export-watch --start 1000 --count 1000 > more.json
ltr-wallet-cli --network regtest call importwatchkeys - < more.json
```

**With a phone as the offline machine** (not in the released apps: [KNOWN_ISSUES.md](KNOWN_ISSUES.md), "Wallet")**.** The Android app's offline signer mode does the offline side without a
cable or a file: it shows its public keys as an animated QR code (`LTRW/` frames, up to 150 keys of each chain at
a time), which the web wallet's first screen ("Watch a wallet kept on an offline phone", camera or paste) or the
desktop app's watch-only card (paste or file) turns into the watch-only wallet; the PSLT goes to the phone as
`LTRP/` frames from Transfer, and comes back signed the same way. The steps, what the phone shows and refuses, and
its bounds are in [SIGNER.md](SIGNER.md), section 11, and [ANDROID.md](ANDROID.md), "Offline signer". Later
batches: `encodewatchframes` on the phone (its export screen, from the next index), then `importwatchkeys` with
the frames, as a JSON list of texts.

## Multisig (2-of-3, one signer offline)
ML-DSA has no extended public keys (ADR 0008), so each cosigner exports a batch of its multisig keys
(account 1) and every multisig wallet holds all three batches, in one agreed order (SPEC [WAL-7]). The
address at each index pays the 2-of-3 policy of the three keys at that index. With the password in
`LTR_WALLET_PASSWORD` as above:

```sh
# Each cosigner, on its own machine: its own HD wallet, and its multisig keys.
ltr-wallet-cli --network regtest --walletdir ~/signer create
ltr-wallet-cli --network regtest --walletdir ~/signer export-watch --multisig --count 1000 > alice.json

# The coordinator (online, holds no key): one bundle per cosigner, in the agreed order.
# The cosigners' list goes in on standard input (`-`): bundles are megabytes, too big for arguments.
{ echo '['; cat alice.json; echo ','; cat bob.json; echo ','; cat carol.json; echo ']'; } |
    ltr-wallet-cli --network regtest call createmultisig 2 -
# It scans the chain first: `getnewaddress` answers once `getwalletinfo` shows "rescanning": false.
ltr-wallet-cli --network regtest call getnewaddress
ltr-wallet-cli --network regtest call createpslt '{"rlt1…": "3"}' 2 > unsigned.json

# Each signing cosigner: its multisig wallet once (mnemonic from standard input), then sign.
ltr-wallet-cli --network regtest --walletdir ~/alice-multisig create-multisig --threshold 2 \
    alice.json bob.json carol.json < words.txt
ltr-wallet-cli --network regtest --walletdir ~/alice-multisig sign <PSLT base64>  # shows what it pays, asks y/N

# The coordinator: merge the signed copies and broadcast.
ltr-wallet-cli --network regtest call combinepslt '["<Alice's PSLT>", "<Carol's PSLT>"]'
ltr-wallet-cli --network regtest call finalizepslt <combined PSLT>
```

A signer recognises change only when it pays one of its own setup's policies, so a coordinator that swaps
the change for a policy of other keys is refused, as in single-key signing. A setup that gives one key
twice (the same seed for two cosigners) is refused, and nodes do not relay spends of such a policy
([POL-13]). Before handing out the last keys, `getwalletinfo` warns; export more from every cosigner
(`exportmultisigkeys` with `start`) and `importmultisigkeys` them in the same order. `create-multisig --setup FILE`
makes the same wallet again from a setup file (`exportmultisigsetup`), which holds the threshold, the bundles in
their order and the fingerprint they are checked against.

### Shared wallets
The web wallet and the desktop app make and use a shared wallet through the wallet service, one device per
cosigner, each with its own `ltr-walletd`. A cosigner's shared wallet holds its own recovery words: it is the
wallet that signs, and no separate single-key wallet is needed on that device.

1. **Keys.** On each device, with no wallet loaded, `createmultisigkeys` (`password`, `count`) makes new recovery
   words and keeps them sealed under the password in `multisig-keys.ltw` in the wallet directory, until the
   shared wallet takes them. The answer shows the words (they are this cosigner's share: write them down)
   and gives the device's bundle (`bundle`, `key_id`) to hand to the other cosigners, as a file or, for a small
   batch, as `LTRW/` frames (`frame_bytes`). After a restart, `getwalletinfo` says `multisig_keys_pending`, and
   `exportmultisigkeys` with the password gives the same bundle again. Until the words were checked
   (`checkrecoverywords`), a browser session may see them again with the password (`multisig_keys_unchecked`,
   `revealmnemonic`, R-11), and the page asks for that check before anything else.
   While keys wait, no other wallet is made in the directory (`multisig_keys_exist`). `discardmultisigkeys` sets
   them aside to start over: their file stays, under another name. If a shared wallet already uses their bundle,
   this device can sign for it only after a restore from their words and the setup file. A key file names each
   key once; one that names a key twice is refused (`multisig_key_twice`).
2. **Setup and fingerprint.** Each device takes the other bundles (files or frames) and calls `createmultisig`
   with `threshold`, `cosigners`, `by_key_id: true`, `own_keys: true`, the password and `dry_run: true`: the
   answer is the setup as the service computed it, with its fingerprint (`setup_id`), each cosigner's `key_id`,
   this device's place (`own_slot`) and the first address. With `by_key_id` the cosigners stand in the order of
   their key IDs, so nobody agrees on an order; without it, in the order given. The cosigners compare the
   fingerprint over a second channel (a call, in person); it is the same on every device only when every device
   holds the same keys of the same cosigners in the same order. Then the same call without `dry_run`, with the
   compared `setup_id`, makes the wallet (refused with `setup_id_mismatch` if the setup differs, and with
   `setup_id_length` unless all 40 digits are given; a browser session must give it, `setup_id_needed`).
   A wallet made from a wrong setup (someone's old key file, another threshold) is taken away with
   `discardmultisigwallet`, as long as no payment ever reached it: the device's keys wait again, for the right
   setup, with the same words and the same key file.
3. **Backup.** `exportmultisigsetup` gives the setup as a file (public keys only). The other cosigners' keys
   cannot be derived from any one cosigner's words, so each person keeps two things: their 24 words and the setup
   file. `recordsetupsaved` notes that a person saved it; a later batch of keys makes a new setup, whose file is
   saved again. The 40 digits of the fingerprint are written down with the words: when no other cosigner's wallet
   is left to compare with, they alone show that a setup file is the right one.
4. **Restore.** `createmultisig` with the file's `threshold`, `cosigners` and `setup_id`, and the cosigner's
   `mnemonic` (or `shares`, the sheets of split words; `passphrase` if there was one) and a new `password`,
   restores that cosigner's wallet: first with `dry_run`, whose `setup_id` is compared with another cosigner's
   screen (or the digits written down; other digits can also mean a setup file from before the last keys were
   added), then without. The cosigners keep the file's order. Words that belong to no cosigner of the file are
   refused (`multisig_not_a_cosigner`), and so are a file of another network and one whose keys do not make its
   fingerprint. The wallet then scans from height 0 and hands out no address until the scan is done. From the
   command line, for a setup file of any size: `ltr-wallet-cli --network <network> --walletdir <folder>
   create-multisig --setup FILE`, with the words from standard input, while the service that uses the folder is
   stopped. The folder is `getwalletinfo`'s `wallet_dir`; the desktop app's is `<data folder>/<network>/wallet`.
5. **Pay.** One cosigner builds the payment (`createpslt`) and signs its share (`signpslt`, unlocked); the PSLT
   travels by file or as frames (`encodepsltframes`). The next cosigner opens it with `decodepslt`, which its own
   service decodes against its own setup: what leaves the wallet (`sent`, the outputs whose `mine` is null), the
   change it recognises as the shared wallet's own (`mine: "change"`, only for one of the setup's own
   addresses, whatever the PSLT claims), the fee, and per input `multisig.signed_by` and `signatures_missing`.
   A PSLT whose output labelled change pays elsewhere carries `refusal` `false_change`, and `signpslt` refuses
   it. Once `signatures_missing` is 0, `finalizepslt` sends it. Copies signed separately are merged with
   `combinepslt`. A signature counts only where it verifies against its cosigner's key: a blob in a cosigner's
   place is not counted by `decodepslt`, is dropped by `combinepslt` (so it never keeps out that cosigner's
   signature from another copy), and is never one of the signatures `finalizepslt` keeps.
6. **Receive.** As with any wallet: every cosigner's wallet has the same address at each index, and watches every
   address of its setup, however far ahead of its own count another device hands one out. A new one hands out none
   before its first scan is done (`rescanning`), since another device may have been paid already. Each device counts
   the addresses it handed out on its own, so two devices can show the same next address. The coins arrive either
   way, but two payers given one address cannot be told apart, so addresses are given out from one device.
   `createinvoice`, whose address must belong to one invoice alone, is refused in a shared wallet
   (`invoice_shared_wallet`). The change of a payment goes to the first change address after the highest one seen in
   a transaction, on every device alike: two payments built at the same time on two devices can share a change
   address, which joins them on the chain and misleads no payer.
7. **More addresses.** The setup has a finite window of addresses (`getwalletinfo`, `multisig.keys` and
   `multisig.keys_left`; a warning below 100). Each cosigner exports its next batch (`exportmultisigkeys` with
   `start` at the current `keys`, unlocked; the bundle names its cosigner's place and the setup it follows), and
   every wallet adds all of them in setup order with `importmultisigkeys`: first with `dry_run`, whose new
   `setup_id` the cosigners compare, then without, with that `setup_id`. A device that is behind (the others
   have added a batch it has not) adds that batch first: a later bundle names the setup it was made for, and has
   no place in another. With every address used, `getnewaddress` and a payment that needs a change address are
   refused with `shared_keys_used_up`.

A browser session (R-11) is held to these rules: `createmultisigkeys`, `discardmultisigkeys` and `createmultisig` only
while no wallet is loaded, and `createmultisig` only as one of the cosigners (`own_keys` or `mnemonic`; a coordinator
is the command line's, `cosigner_keys_needed`); `exportmultisigkeys` from a loaded wallet and `importmultisigkeys`
only with an unlock made by that same session (`wallet_locked`, `unlocked_elsewhere`), and `importmultisigkeys` only
with the `setup_id` that was compared, since a new batch decides the next addresses and a page that could add one
freely could put keys of its own in two cosigners' places; `exportmultisigsetup`, `recordsetupsaved`, `combinepslt`
and `decodepslt` use no key. A page gives the service the other cosigners' bundles, so it could give keys of its own:
the service refuses a setup without this device's own keys (`multisig_not_a_cosigner`), a key given twice, and keys of
another account or network, and every fingerprint it answers is its own computation over every key it holds, 40
digits. Other keys in a cosigner's place, at any index, give another fingerprint and another `key_id`, which is why
the whole fingerprint is compared on every device before any address is used, and again after every extension. A
`key_id` covers every key of a key file (SPEC [WAL-7]), and in a setup every key it holds of that cosigner.

The fingerprint a page shows is only as honest as the page. A page that runs script of its own can show any
text, a false fingerprint included, and the user types the wallet's password into that same page. The check that
does not depend on the page is the command line on the same device: `ltr-wallet-cli --network <network> call getwalletinfo`
(with `call --rpcport <port>` for a service on another port, and its `--datadir` or `--walletdir`) prints
`multisig.setup_id` as the service computed it (and `ltr-wallet-cli addresses` prints it from the wallet directory,
see "Addresses offline"), to compare with the other cosigners' before any address is used and after every
extension.

Sizes: a key in a bundle file takes about 3,960 bytes of JSON, so a bundle of 1,000 keys per chain is about
7.9 MB. A browser session's `createmultisig` and `importmultisigkeys` carry every bundle in one body of at most
64 MiB (every other browser call at most 1 MiB), and the desktop app saves files of up to 64 MiB. That is the largest
setup file the pages save and restore. The bundles of a new shared wallet together take at most half of it, so there is
always room to add as many keys again; the pages make smaller bundles for more cosigners. Keys per chain, by the number
of cosigners:

| Cosigners | 2–4 | 5 | 6 | 7–8 | 9–10 | 11–13 | 14–16 |
|---|---|---|---|---|---|---|---|
| Keys per chain | 1,000 | 800 | 600 | 500 | 400 | 300 | 250 |

The command line makes 1,000 whatever the number of cosigners, unless told otherwise. As frames a key takes 1,972 bytes: one export carries at
most 265 keys per chain, and 100 keys per chain are about 395 frames of 1,000 bytes. Larger bundles travel as files.

"Add more keys" makes a batch as large as the setup file still has room for, and none once it is full: a shared wallet
with 2 cosigners holds up to 4,150 keys per chain from the pages, one with 3 up to 2,750, one with 16 up to 500. For more
addresses the pages say to make a new shared wallet and send the coins to it. The command line adds keys past that
(`importmultisigkeys`, at most 64 MiB of new bundles per call), and saves and restores the larger setup file
(`ltr-wallet-cli call exportmultisigsetup > setup.json`, up to 1 GiB, and the command in step 4).

A wallet watches every address of its setup, so its size decides what the service holds. Measured on a laptop: an opened
wallet with 3 cosigners and 1,000 keys per chain takes about 30 MB of memory, one with 16 cosigners and 2,000 per chain
(4,000 addresses) about 250 MB; the larger one opens in under a second, unlocks in about 4 seconds, and takes up to 620 MB
of memory while it is made or extended and 256 to 512 MB on the disk. A setup file of nearly 64 MiB takes the service up to
620 MB while it is restored.

**The screens.** The web wallet and the desktop app (not the browser wallet, not the Android app) do the steps above
from their pages (`apps/wallet-web/src/pages/Shared*.tsx`). With no wallet loaded, the start screen offers "Create a shared
wallet" and "Restore a shared wallet".

*Create*: how many cosigners and how many must sign (default 2 of 3), with a sentence on what the choice means: any 2 of
the 3 devices must sign and one device alone cannot spend; with 1, that any one device spends alone; with all, that one
lost device locks the coins for good unless that person restores it. Then this device's keys (`createmultisigkeys`): the
24 words shown and three of them checked, then "Save your key file". Then the other cosigners' key files, in any order (a
file, pasted text or `LTRW/` frames). Then the comparison (a dry `createmultisig` with `by_key_id`): the fingerprint large,
its 40 digits in ten groups of four, the first address and each cosigner's `key_id`, with a tick "The fingerprint is the
same on every device" before the step that carries the `setup_id`. Last, "Save the setup file" (`exportmultisigsetup`), with
the sentence that each cosigner keeps two things, their 24 words and this file, and a tick that it was saved
(`recordsetupsaved`) before "Continue"; left without it, the wallet's overview goes on asking for the file. The page says
that it cannot prove the fingerprint itself; in the browser, once the wallet exists, it names the command that prints it
from the service, for this service's network and port. The desktop app keeps its own data folder and does not show the
command.

*A setup cut short*: a device whose keys wait (`multisig_keys_pending`) is offered nothing but them: "Continue creating
the shared wallet", "Save your key file again", and, with a warning and a tick, "Discard these keys and start over". While
the words were never checked, both ways lead first to the password, the words again and the check of three of them. The
same holds once the wallet exists, as for a single-key wallet made from the page.

*Restore*: the setup file, read strictly (its format and version, this network, 2 to 16 cosigners, a threshold among
them, a 40-digit fingerprint, at most 64 MiB; for a larger one the page gives the whole command, with this service's
network and folder); this cosigner's 24 words or sheets, the passphrase if there was one, and a new password; the
comparison with the fingerprint in another cosigner's wallet, or the one written down; then the scan.

*Pay*: Send's review ends in "Sign and pass on": after the signature the payment is shown as "1 of 2 signatures", as a
file and, when it is small, as QR frames. "Sign a payment" opens a payment (file, QR or pasted text) and shows what
`decodepslt` says before anything is signed: the amount sent, the fee, each output as paying out or as change to this
wallet, who has signed, how many signatures are missing and any refusal (`false_change`: "Sign" is not offered; a fee above
the limits: only after a tick of its own; signed by this device already: said so). It signs only after the password, with
an unlock for that signature, and offers "Send" when none is missing; "Combine" merges two copies signed separately, and
says so when the two are too large together for one call. "Requests" is not there, and a payment on its way is not
replaced by a faster one or cancelled from the page.

*Settings* shows the fingerprint, M of N, the cosigners (this device marked), the addresses left, the setup file again
and "Add more keys" (`exportmultisigkeys` from `keys.receive`; the others' new files, put in their places by the
`cosigner` they name and refused when made for another setup; `importmultisigkeys` with `dry_run`, the new fingerprint
compared, then the keys added and the new setup file saved). The tick that a setup file is saved is there only after a
save: in the desktop app once the file is where the person chose, in a browser once the browser was given it. While no
payment has reached the wallet, "Remove this shared wallet" takes away one made from a wrong setup
(`discardmultisigwallet`). After a theft (a device, or its 24 words) the page says to make a new shared wallet with
new keys and send the coins to it. Each file is also offered as text to copy, and a key file can be pasted; in the
desktop app, **Save** opens the system's "Save as" dialog (docs/DESKTOP.md, "Files the wallet window saves").

### Addresses offline
`ltr-wallet-cli addresses` and `ltr-wallet-cli check-address` read the wallet directory and nothing else:
no node, no service, no network, so they run on an air-gapped signer. For a multisig wallet they compute
the setup's own addresses: the P2PQMS address of the policy of the cosigners' keys at each index, in setup
order, with this network's prefix, which is exactly what a coordinator of the same setup hands out at that
index (`getnewaddress`, `listreceiveaddresses`). They print the setup's `setup_id` (the first 20 bytes, in
hex, of SHA-256 over the threshold, the number of cosigners and, per cosigner in setup order and per chain,
the number of keys and every key), which the coordinator's `getwalletinfo` shows under `multisig` too: the
same id means the same cosigners in the same order with the same keys at every index. Every key batch is in
it, so two wallets compare equal only once they hold the same batches (a wallet that has imported a batch
the other has not shows another id). Compare all
40 digits, on every device. Programs of 0.1.1 from before patch 6 print the first 16 of them only.
A cosigner's wallet refuses a setup, or a later batch (`importmultisigkeys`, which then needs it unlocked),
whose own slot holds a key its recovery words do not derive.

```sh
# The deposit addresses at indices 0..19 (receive chain; --change for change), as JSON.
ltr-wallet-cli --network regtest --walletdir ~/b-multisig addresses --start 0 --count 20
# Is this the setup's address at the index the coordinator reported (validateaddress)? Exit status 1,
# with the reason, if not.
ltr-wallet-cli --network regtest --walletdir ~/b-multisig check-address rlt1… --index 12345
# Is this one of mine, and at which index? Searches the first 1,000 indices of each chain.
ltr-wallet-cli --network regtest --walletdir ~/b-multisig check-address rlt1…
```

`check-address --index <n>` checks the address against index `n` on the receive and change chains: one
key each, however far `n` is. That is the per-address check: take `n` from the online service's
`validateaddress`. Without `--index`, `check-address` looks the address up among the wallet's keys, then
searches the first `--search` indices (default 1,000, at most 10,000) of each chain, so an address
further on is reported as not found there (use `--index`). An address of another network, another setup (the same
cosigners in another order are another setup), or a single-key wallet is "not this wallet's". A multisig
wallet answers only as far as its setup has keys: a search that stopped there says so, and `--index` past
them is refused with how many it has (add the later key batch first). An HD wallet derives keys past its pool, which needs
the password (asked on the terminal, or `LTR_WALLET_PASSWORD` or `--password-file`; never an argument);
the keys derived for this are not kept. A wallet with an encrypted database ([WAL-13]) needs the password
to read any address. A watch-only wallet knows only the keys it was given. Savings locks ([WAL-12]) are
not deposit addresses and are not listed. Online, `validateaddress` gives the same `chain` and `index` for
the wallet's own addresses.

Tested (`crates/ltr-wallet/tests/address_window.rs`, `tests/walletd.rs`): an offline cosigner's wallet
lists the coordinator's addresses at indices 0..k, index for index, with the same `setup_id`, and
`check-address` finds each at its index, by search and with `--index` (another index is refused; an HD
wallet checks index 30,000 with one key per chain); an address of the same cosigners in another order, a cosigner's
single-key address, and the setup's address written for another network are reported as not this wallet's.
