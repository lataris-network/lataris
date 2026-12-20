# The cryptography Lataris uses

This page lists every cryptographic primitive and library Lataris uses: what it is used for, which crate and
version `Cargo.lock` pins, the standard or specification it implements, and the project's own security page.
It describes what the code does; the rules themselves are in [SPEC.md](SPEC.md), the reasons for the choices in
the ADRs ([adr/](adr)), and what the cryptography does and does not protect in
[THREAT_MODEL.md](THREAT_MODEL.md). To report a problem, see [SECURITY.md](../SECURITY.md).

Versions are those of the workspace `Cargo.lock`. The desktop app (`apps/desktop/src-tauri/Cargo.lock`), the
Android app (`apps/mobile/src-tauri/Cargo.lock`) and the fuzz targets (`fuzz/Cargo.lock`) have lock files of
their own; where a version there differs, it is named. `cargo tree -i <crate>` shows who depends on a crate.
Every link was requested over HTTPS on 2026-12-12 and answered with status 200 (NIST's servers answer some
HEAD requests with 404, so those were checked with GET).

| Primitive | Used for | Crate (version) |
|---|---|---|
| ML-DSA-65 (FIPS 204) | transaction signatures, the keys of every wallet | `ml-dsa` 0.1.3 |
| SLH-DSA-SHA2-128s (FIPS 205) | P2SLH and hybrid outputs (regtest only) | `slh-dsa` 0.2.0 |
| ML-KEM-768 (FIPS 203) with X25519 | key exchange of the encrypted peer-to-peer transport | `ml-kem` 0.3.7, `x25519-dalek` 3.0.0 |
| SHA-256 (FIPS 180-4) and SHA-512 | hashes, ids, merkle trees, key derivation | `sha2` 0.11.3 |
| Argon2id (RFC 9106) | the key of the wallet file | `argon2` 0.6.0 |
| XChaCha20-Poly1305 | the wallet file and the sealed wallet database | `chacha20poly1305` 0.11.0 |
| ChaCha20-Poly1305 (RFC 8439) | packets of the peer-to-peer transport | `chacha20poly1305` 0.11.0 |
| BIP-39 word list | the 24 recovery words | none (the list is in the source) |
| RandomX | proof of work | vendored C++ (v2.0.1), no crate |
| TLS | outgoing HTTPS | `rustls` 0.23.49, `ring` 0.17.14 |
| HKDF, HMAC, PBKDF2, SHA-3 | key schedule, authentication, seed stretching | `hkdf` 0.13.0, `hmac` 0.13.0, `pbkdf2` 0.13.0, `sha3` 0.12.0 |
| secp256k1, RIPEMD-160, Ed25519 | the swap maker's Bitcoin keys; release-key signatures | `k256` 0.14.0, `ripemd` 0.2.0, `ssh-key` 0.7.0 (desktop) |
| Tauri | the desktop and Android app shell | `tauri` 2.13.1 |

## ML-DSA (FIPS 204)

- **Used for.** Every transaction input is authorised by an ML-DSA-65 signature, in pure mode, with hedged
  signing, the context string `LATARIS/tx/v1` and strict decoding (SPEC [LOCK-2], [SIG-2], [SIG-4], ADR 0002).
  Wallet keys are made from the 24 recovery words with hardened derivation (ADR 0008).
- **Crate.** `ml-dsa` 0.1.3 (RustCrypto, before version 1.0), in every lock file. The
  differential tests and the fuzz target `mldsa` compare it with `fips204` 0.5.0, a second implementation. The
  NIST ACVP vectors for ML-DSA-65 are in `testdata/acvp/`.
- **Standard.** [FIPS 204, Module-Lattice-Based Digital Signature Standard](https://csrc.nist.gov/pubs/fips/204/final)
  ([PDF](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.204.pdf)).
- **Project.** [RustCrypto/signatures, `ml-dsa`](https://github.com/RustCrypto/signatures/tree/master/ml-dsa),
  [documentation](https://docs.rs/ml-dsa/0.1.3); security page:
  [RustCrypto/signatures security policy](https://github.com/RustCrypto/signatures/security/policy).

## SLH-DSA (FIPS 205)

- **Used for.** SLH-DSA-SHA2-128s is the hash-based half of P2SLH (`0x03`) and hybrid (`0x04`) outputs, which a
  hybrid coin spends together with an ML-DSA-65 signature (ADR 0016, SPEC [LOCK-6], [LOCK-7]). These outputs
  are active on regtest only.
- **Crate.** `slh-dsa` 0.2.0 (RustCrypto, released 2026-12-03). The tests use the NIST ACVP vectors and
  `fips205` 0.5.0 as a second implementation, and a verifier written from the standard in plain Python
  (`scripts/vectors/slhdsa_ref.py`) checks the vectors.
- **Standard.** [FIPS 205, Stateless Hash-Based Digital Signature Standard](https://csrc.nist.gov/pubs/fips/205/final)
  ([PDF](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.205.pdf)).
- **Project.** [RustCrypto/signatures, `slh-dsa`](https://github.com/RustCrypto/signatures/tree/master/slh-dsa),
  [documentation](https://docs.rs/slh-dsa/0.2.0); security page:
  [RustCrypto/signatures security policy](https://github.com/RustCrypto/signatures/security/policy).

## ML-KEM (FIPS 203) and X25519 (RFC 7748)

- **Used for.** The version 2 peer-to-peer transport opens with a hybrid key exchange: ML-KEM-768 and X25519
  together, so the session keys hold while either one does (SPEC [P2P-12], ADR 0009). The two shared secrets
  go into an HKDF-SHA256 key schedule.
- **Crates.** `ml-kem` 0.3.7, `x25519-dalek` 3.0.0 on `curve25519-dalek` 5.1.0. ML-KEM
  is checked against the NIST ACVP vectors in `testdata/acvp/`.
- **Standards.** [FIPS 203, Module-Lattice-Based Key-Encapsulation Mechanism Standard](https://csrc.nist.gov/pubs/fips/203/final)
  ([PDF](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.203.pdf)); [RFC 7748, Elliptic Curves for Security](https://www.rfc-editor.org/rfc/rfc7748).
- **Projects.** [RustCrypto/KEMs, `ml-kem`](https://github.com/RustCrypto/KEMs/tree/master/ml-kem),
  [documentation](https://docs.rs/ml-kem/0.3.7) (the repository publishes no security policy);
  [curve25519-dalek](https://github.com/dalek-cryptography/curve25519-dalek) (the repository publishes no
  security policy), [`x25519-dalek` documentation](https://docs.rs/x25519-dalek/3.0.0).

## SHA-256 (FIPS 180-4) and SHA-512

- **Used for.** SHA-256 is the hash of the protocol: a block id is the double SHA-256 of its header, and every other
  hash, transaction ids, merkle nodes and signature hashes among them, is a tagged SHA-256 (SPEC §1, ADR 0003);
  it is also the hash of the peer-to-peer key schedule. SHA-512 appears only inside the wallet: PBKDF2-HMAC-SHA512 turns the recovery
  words into a seed, and HMAC-SHA512 derives keys from it (ADR 0008).
- **Crate.** `sha2` 0.11.3. A second copy, 0.10.9, is pulled in by other dependencies.
- **Standard.** [FIPS 180-4, Secure Hash Standard](https://csrc.nist.gov/pubs/fips/180-4/upd1/final)
  ([PDF](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.180-4.pdf)).
- **Project.** [RustCrypto/hashes, `sha2`](https://github.com/RustCrypto/hashes/tree/master/sha2),
  [documentation](https://docs.rs/sha2/0.11.3); security page:
  [RustCrypto/hashes security policy](https://github.com/RustCrypto/hashes/security/policy).

## Argon2id (RFC 9106)

- **Used for.** The key that encrypts the wallet file is derived from the password with Argon2id (SPEC [WAL-3]).
  Writers use 64 MiB, 3 passes and 1 lane; a reader on the main network and the public testnet refuses less than
  19 MiB and 2 passes unless told to.
- **Crate.** `argon2` 0.6.0, with its working memory wiped after use.
- **Standard.** [RFC 9106, Argon2](https://www.rfc-editor.org/rfc/rfc9106).
- **Project.** [RustCrypto/password-hashes, `argon2`](https://github.com/RustCrypto/password-hashes/tree/master/argon2),
  [documentation](https://docs.rs/argon2/0.6.0); security page:
  [RustCrypto/password-hashes security policy](https://github.com/RustCrypto/password-hashes/security/policy).

## XChaCha20-Poly1305 and ChaCha20-Poly1305

- **Used for.** XChaCha20-Poly1305 encrypts the wallet file, with the file header as associated data, and the
  rows of the wallet's sealed database (SPEC [WAL-3], [WAL-13]). ChaCha20-Poly1305 encrypts the packets of the
  version 2 peer-to-peer transport, with a new key every 224 packets (SPEC [P2P-13]).
- **Crate.** `chacha20poly1305` 0.11.0 (with `chacha20` 0.10.2 and `poly1305` 0.9.1), keys wiped on drop.
- **Standards.** [RFC 8439, ChaCha20 and Poly1305 for IETF Protocols](https://www.rfc-editor.org/rfc/rfc8439);
  XChaCha20-Poly1305 is specified by the Internet-Draft
  [draft-irtf-cfrg-xchacha](https://datatracker.ietf.org/doc/draft-irtf-cfrg-xchacha/)
  ([text of version 03](https://www.ietf.org/archive/id/draft-irtf-cfrg-xchacha-03.txt)); it is not an RFC.
- **Project.** [RustCrypto/AEADs, `chacha20poly1305`](https://github.com/RustCrypto/AEADs/tree/master/chacha20poly1305),
  [documentation](https://docs.rs/chacha20poly1305/0.11.0); security page:
  [RustCrypto/AEADs security policy](https://github.com/RustCrypto/AEADs/security/policy).

## BIP-39 word list

- **Used for.** A wallet's recovery phrase is 24 words from the English BIP-39 list: 256 bits of entropy plus a
  checksum, stretched to a seed with PBKDF2-HMAC-SHA512 (2,048 rounds, as BIP-39 says). The list is
  `crates/ltr-wallet/src/bip39-english.txt`; the mnemonic code is Lataris's own (`crates/ltr-wallet/src/mnemonic.rs`)
  and is tested against the BIP-39 vectors. Lataris uses BIP-39 for the words only: the keys derived from them are
  ML-DSA keys (ADR 0008).
- **Specification.** [BIP-39, Mnemonic code for generating deterministic keys](https://github.com/bitcoin/bips/blob/master/bip-0039.mediawiki)
  and its [English word list](https://github.com/bitcoin/bips/blob/master/bip-0039/english.txt).
- **Project.** [bitcoin/bips](https://github.com/bitcoin/bips). The key stretching uses `pbkdf2` 0.13.0 and `hmac`
  0.13.0 ([RFC 8018](https://www.rfc-editor.org/rfc/rfc8018), [RFC 2104](https://www.rfc-editor.org/rfc/rfc2104));
  security pages:
  [RustCrypto/password-hashes](https://github.com/RustCrypto/password-hashes/security/policy),
  [RustCrypto/MACs](https://github.com/RustCrypto/MACs/security/policy).

## RandomX

- **Used for.** Proof of work: a block's work is `RandomX-LTR(K(h), header)`, while the block id stays double
  SHA-256 (SPEC [POW-1]–[POW-4], ADR 0022). Mining runs RandomX version 2 (`RANDOMX_FLAG_V2`).
- **Code.** The reference implementation, tag `v2.0.1`, is vendored in `crates/ltr-randomx/vendor/RandomX/`
  and built by `build.rs`; nothing is fetched at build time. One line differs from upstream, the Argon2 salt
  that fills the cache, which makes Lataris's cache and dataset differ from every other network's
  (`crates/ltr-randomx/VENDOR.md`). `scripts/vendor_randomx.sh` checks that this is the only difference, and
  `scripts/randomx_upstream_vectors.sh` runs upstream's own tests on the vendored files.
- **Specification and design.** [RandomX specification](https://github.com/tevador/RandomX/blob/master/doc/specs.md)
  and [design document](https://github.com/tevador/RandomX/blob/master/doc/design.md).
- **Project.** [tevador/RandomX](https://github.com/tevador/RandomX). The repository publishes no security
  policy file.
- **Upstream review reports.** The upstream project publishes four reports in its
  [`audits` directory](https://github.com/tevador/RandomX/tree/master/audits), all from 2019 and written for
  version 1 of the algorithm:
  [Kudelski Security](https://raw.githubusercontent.com/tevador/RandomX/master/audits/Report-Kudelski.pdf),
  [Quarkslab](https://raw.githubusercontent.com/tevador/RandomX/master/audits/Report-Quarkslab.pdf),
  [Trail of Bits](https://raw.githubusercontent.com/tevador/RandomX/master/audits/Report-TrailOfBits.pdf) and
  [X41 D-Sec](https://raw.githubusercontent.com/tevador/RandomX/master/audits/Report-X41.pdf).
  Lataris uses version 2, whose changes from version 1 those reports do not cover (programs of 384 instructions,
  fewer rounding changes, AES mixing, deeper prefetch; ADR 0022).

## rustls and ring

- **Used for.** Outgoing HTTPS only: the wallet service's payment webhooks (`bins/ltr-walletd`), the swap
  client's calls to a maker (`crates/ltr-swap`) and the desktop app's check for a new version
  (`apps/desktop/src-tauri/src/update.rs`, which also uses the bundled Mozilla root certificates through
  `webpki-roots` 1.0.12 and `rustls-webpki` 0.103.17). The nodes, the explorer and the wallet service serve plain
  HTTP on the loopback address by default; a reverse proxy holds the TLS certificate of a public service. No consensus rule
  depends on TLS.
- **Crates.** `rustls` 0.23.49 with its `ring` provider only (no aws-lc), and `ring` 0.17.14, which rustls uses
  for the TLS 1.2 and 1.3 primitives. Lataris does not call `ring` itself. rustls 0.23.48 marks its `ring`
  provider deprecated, because `ring` has no post-quantum key exchange, and 0.23.49 deprecates the
  constructors that picked the process default provider by themselves; the code names the provider (once in
  `crates/ltr-swap`, which `ltr-walletd` uses too, and once in the desktop app's update check), with an
  `#[expect(deprecated)]` that stops the build the day rustls lifts the deprecation. `ring` stays because it
  keeps `aws-lc`, C code built with `cmake`, out of the build, the Windows cross-build included; no consensus
  rule depends on TLS.
- **Standard.** TLS 1.2 and 1.3, as implemented by rustls.
- **Project.** [rustls](https://github.com/rustls/rustls), [documentation](https://docs.rs/rustls/0.23.49);
  security page: [rustls security policy](https://github.com/rustls/rustls/security/policy).
  [ring](https://github.com/briansmith/ring), [documentation](https://docs.rs/ring/0.17.14); security page:
  [ring security policy](https://github.com/briansmith/ring/security/policy).

## The other RustCrypto crates

These are the RustCrypto crates not described above. All are pinned in `Cargo.lock`.

| Crate | Version | Used for | Specification | Project and security page |
|---|---|---|---|---|
| `hkdf` | 0.13.0 | the key schedule of the v2 transport | [RFC 5869](https://www.rfc-editor.org/rfc/rfc5869) | [RustCrypto/KDFs](https://github.com/RustCrypto/KDFs/tree/master/hkdf), [docs](https://docs.rs/hkdf/0.13.0) (no security policy in the repository) |
| `hmac` | 0.13.0 | HMAC-SHA512 key derivation in the wallet, HMAC-SHA256 in the RPC authentication, the webhook signatures and the sealed database, PBKDF2 | [RFC 2104](https://www.rfc-editor.org/rfc/rfc2104) | [RustCrypto/MACs](https://github.com/RustCrypto/MACs/tree/master/hmac), [docs](https://docs.rs/hmac/0.13.0), [security policy](https://github.com/RustCrypto/MACs/security/policy) |
| `pbkdf2` | 0.13.0 | BIP-39 seed stretching | [RFC 8018](https://www.rfc-editor.org/rfc/rfc8018) | [RustCrypto/password-hashes](https://github.com/RustCrypto/password-hashes/tree/master/pbkdf2), [docs](https://docs.rs/pbkdf2/0.13.0), [security policy](https://github.com/RustCrypto/password-hashes/security/policy) |
| `sha3` | 0.12.0 | the checksum of Tor v3 onion addresses | [FIPS 202](https://csrc.nist.gov/pubs/fips/202/final) | [RustCrypto/hashes](https://github.com/RustCrypto/hashes/tree/master/sha3), [docs](https://docs.rs/sha3/0.12.0), [security policy](https://github.com/RustCrypto/hashes/security/policy) |
| `zeroize` | 1.9.2 | wiping keys, seeds and passwords from memory | none | [RustCrypto/utils](https://github.com/RustCrypto/utils/tree/master/zeroize), [docs](https://docs.rs/zeroize/1.9.2), [security policy](https://github.com/RustCrypto/utils/security/policy) |
| `k256` | 0.14.0 | secp256k1 keys of the swap maker (`crates/ltr-swap`, `bins/ltr-maker`) | [SEC 2](https://www.secg.org/sec2-v2.pdf) | [RustCrypto/elliptic-curves](https://github.com/RustCrypto/elliptic-curves/tree/master/k256), [docs](https://docs.rs/k256/0.14.0), [security policy](https://github.com/RustCrypto/elliptic-curves/security/policy) |
| `ripemd` | 0.2.0 | RIPEMD-160 in Bitcoin key identifiers (BIP-32, `crates/ltr-swap`) | [RIPEMD-160](https://homes.esat.kuleuven.be/~bosselae/ripemd160.html) | [RustCrypto/hashes](https://github.com/RustCrypto/hashes/tree/master/ripemd), [docs](https://docs.rs/ripemd/0.2.0), [security policy](https://github.com/RustCrypto/hashes/security/policy) |
| `ssh-key` | 0.7.0 (desktop app) | checking the SSH signatures (Ed25519) on the release file the app's update check reads | [SSHSIG](https://github.com/openssh/openssh-portable/blob/master/PROTOCOL.sshsig), [RFC 8032](https://www.rfc-editor.org/rfc/rfc8032) | [RustCrypto/SSH](https://github.com/RustCrypto/SSH/tree/master/ssh-key), [docs](https://docs.rs/ssh-key/0.7.0), [security policy](https://github.com/RustCrypto/SSH/security/policy) |

The organisation page of all of them is [github.com/RustCrypto](https://github.com/RustCrypto). `fips204` 0.5.0
([repository](https://github.com/integritychain/fips204), [documentation](https://docs.rs/fips204/0.5.0)) and
`fips205` 0.5.0 ([repository](https://github.com/integritychain/fips205), [documentation](https://docs.rs/fips205/0.5.0))
are not in any shipped binary: they are the second implementations of ML-DSA and SLH-DSA that the tests and fuzz
targets compare against.

## Tauri

- **Used for.** The desktop app (`apps/desktop`) and the Android app (`apps/mobile`) are Tauri 2 applications:
  a Rust process with the web wallet in the system's web view (`wry` 0.58.2). Tauri is not a cryptographic
  library. It is listed because it decides what the web view may do: which commands the page can call, which
  files and origins it can reach. The wallet's keys and encryption stay in Lataris's own Rust code
  (`crates/ltr-wallet`), not in the page.
- **Crate.** `tauri` 2.13.1 in the desktop and the Android lock files.
- **Project.** [Tauri](https://github.com/tauri-apps/tauri), [documentation](https://docs.rs/tauri/2.13.1),
  [Tauri security documentation](https://v2.tauri.app/security/); security page:
  [Tauri security policy](https://github.com/tauri-apps/tauri/security/policy).

## What is not here

- The web wallet runs the same Rust code compiled to WebAssembly (`crates/ltr-wallet-web`), not a JavaScript
  implementation.
- Every key and nonce comes from the operating system's random number generator through `getrandom`; in the
  browser, `getrandom` reads `crypto.getRandomValues`.
- Lataris has no code of its own for a cipher, a hash function or a signature scheme. The BIP-39 mnemonic
  code, the protocol's tagged hashes and its key schedules are Lataris's own compositions of the primitives
  above, specified in SPEC and the ADRs.
