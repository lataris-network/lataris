# ADR 0008: Wallet keys from a BIP39 mnemonic with hardened-only derivation
Status: accepted (2026-12-05)

**Decision.** 24-word BIP39 mnemonic (256-bit entropy) → PBKDF2 seed → HMAC-SHA512 hardened derivation along
`m/purpose'/coin'/account'/change'/index'`. The left 32 bytes of each leaf are the FIPS 204 key-generation seed ξ.

**Why.** 256-bit entropy keeps 128-bit security under Grover. Lattice keys have no homomorphic structure that
would allow non-hardened derivation (a child public key computed from its parent's public key), so there are
no extended public keys. Watch-only wallets import an
explicit list of addresses or public keys instead. ML-DSA key generation is deterministic from ξ, so one mnemonic
restores every key.

**Consequences.** A watch-only wallet can't derive new receive addresses by itself. Address batches are exported
from the signing wallet as versioned watch-key bundles (SPEC [WAL-6], review finding R-15): 1,000 keys per chain
by default, more from a given index later; the watch-only wallet warns while 100 remain. The wallet file is encrypted with Argon2id + XChaCha20-Poly1305.
