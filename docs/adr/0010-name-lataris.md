# ADR 0010: The name Lataris, and every consensus identifier that carries it
Status: accepted (2026-12-06)

**Decision.** The project is named **Lataris**, ticker **LTR**. The name comes from *lattice*: the lattice
mathematics of ML-DSA (ADR 0002) and ML-KEM (ADR 0009) protects the coin against quantum computers. The
project was renamed to Lataris before its first release, and the rename covered consensus as well as the
display name. These identifiers carry it:

| What | Value |
|---|---|
| Tagged-hash tags ([HASH-1]) | `LTR/…` |
| Signing and transport context strings | `LATARIS/tx/v1`, `LATARIS/p2p/v2`, `LATARIS/p2p/auth/v1` |
| Address HRPs ([ADDR-1]) | `lt`, `tlt`, `rlt` |
| P2P magic (§6.1) | `A7 4D 41 49`, `A7 44 45 56`, `A7 52 45 47` |
| Genesis message ([GEN-1]) | `Lataris genesis 2026-12-06: post-quantum sound money, ML-DSA-65 + SHA-256` |
| Wallet master key ([WAL-1]) | `Lataris ML-DSA seed` |
| Partially signed transactions | PSLT (partially signed Lataris transaction, [WAL-4]) |
| Programs and crates | `latarisd`, `lataris-cli`, `ltr-*` |
| File magics, wallet file, data directory | `LTRPEER1`, `LTRANCH1`, `wallet.ltw`, `~/.lataris` |

The magic's first byte, `0xA7`, is not printable ASCII, so a stream of text is never mistaken for the start
of a message.

Every genesis block was mined under the new name (`crates/ltr-consensus/examples/mine_genesis.rs`), so every
genesis hash, and with it every sighash domain ([SIG-1]), carries it. Every vector file was generated under
it, and devnet data from before the rename was discarded.

**Why.**
- *Why rename the consensus identifiers too.* Tags, context strings, HRPs and magic outlive any display name.
  Changing them later would be a hard fork, and every signature, address and vector would carry the old name
  forever. While no coin has value, the change costs only regeneration.
- *Why it is safe.* Every identifier is distinct from the one it replaced, so nothing signed, hashed or
  addressed under the working name is valid under Lataris. A node built before the rename and a current node
  can't connect (the magic differs) and can't agree on any block (the genesis differs). This is the clean
  separation a rename should give.
- *Why "Lataris".* The name had to have a free `.com` domain.
  - About 230 candidates were checked, first by DNS and then by a Verisign WHOIS query. "Fides" was the
    first choice, but fides.com is registered.
  - lataris.com was unregistered at the time of the check, and a web search found no coin or company of
    that name.
  - Registering the domain and a trademark search come before any public use of the name.

**Consequences.**
- The SPEC states these values. The Python references (`scripts/vectors/`) follow the SPEC, and their
  vectors agree with the code.
- Wallets and data directories made before the rename can't be read. None held value.
