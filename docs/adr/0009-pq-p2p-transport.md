# ADR 0009: Encrypted P2P transport with a hybrid ML-KEM-768 + X25519 key exchange
Status: accepted (2026-12-06). Specified in SPEC [P2P-12]–[P2P-14].

**Decision.** Connections are encrypted (transport v2):
- **Key exchange:** an ephemeral X25519 exchange and an ML-KEM-768 encapsulation, both in one round trip.
- **Key derivation:** HKDF-SHA256 over both shared secrets and the whole handshake transcript.
- **Packets:** ChaCha20-Poly1305, with the length encrypted and authenticated separately. The key is replaced
  every 224 packets.
- **Compatibility:** nodes fall back to the unencrypted v1 framing for peers that don't support v2.

**Why.**
- *Why encrypt at all.* Without encryption, an observer of the network learns which transactions a node
  originates, and can tamper with traffic undetected. A quantum adversary who records traffic today could
  also decrypt any classical key exchange later ("harvest now, decrypt later"). The chain's signatures are
  post-quantum (ADR 0002), so the transport should be too.
- *Why hybrid.* ML-KEM is new: X25519 keeps today's security if a flaw is found in ML-KEM or its
  implementation, and ML-KEM keeps it against a quantum computer. The derived keys are secret while either
  holds, the "concatenate both secrets, then the transcript" combiner of X-Wing and of TLS hybrid key
  exchange drafts. The transcript (which contains `ek` and `ct`) is in the input, so the keys are bound to
  this exact exchange.
- *Why ML-KEM-768.* It is NIST category 3, matching ML-DSA-65 (ADR 0002). Its 1,184-byte key and 1,088-byte
  ciphertext are paid once per connection.
- *Design choices.*
  - **No look-like-random handshake.** A handshake can be disguised as random bytes with special curve-point
    encodings and random padding, but an ML-KEM encapsulation key is not uniformly random, so this handshake
    can't be made to look like random bytes. We don't try: v2 starts with a fixed 16-byte prefix, which makes
    telling v1 from v2 simple and exact.
  - **The length is encrypted with the AEAD.** A length encrypted with a bare ChaCha20 keystream is not
    authenticated until the body has been read. We use an AEAD for the length too (16 more bytes per packet),
    so a tampered length is rejected before the body is read.
  - **Rekeying every 224 packets, and no peer authentication by default** (pinned peers: amendment 1), with a
    session id the operators can compare.
- *Why opportunistic, not mandatory.* A node can switch v2 off (`--v2transport=false`) and still talk to every
  peer. The cost is that an active attacker can force v1. Mandatory v2 would remove the
  downgrade but split v1-only nodes off the network.

**Consequences.**
- A handshake costs 2,352 bytes and one ML-KEM key generation, encapsulation and decapsulation (well under
  a millisecond each).
- Each message carries 48 bytes of framing (length block 20, command 12, tag 16) instead of v1's 24.
- The transport is not authenticated, so it does not stop an active man-in-the-middle. It stops passive
  observation, tampering, and later decryption of recorded traffic.
- Peer authentication (for example, known peer keys) can be added later without changing the packet layer.
- Keys and secrets are wiped from memory after use. ML-KEM is pinned to the NIST ACVP vectors.

## Amendment 1 (2026-12-06): pinned peers (SPEC [P2P-16])
**Decision.** Authentication is optional and per peer. Every node has a long-term ML-DSA-65 identity key
(`p2pidentity.key`). An operator who trusts a particular node pins its fingerprint
(`--addnode <addr>#<fingerprint>`). Over v2, the dialler first sends `authreq = TaggedHash("LTR/p2pauth",
session_id ‖ fingerprint)`. The peer answers with its public key and a signature over the session id only if
the request names its own fingerprint, and the dialler requires that answer before `version`. A pinned peer
never falls back to v1.

**Why.**
- Signing the session id binds the identity to this key exchange. An attacker in the middle has a different
  session id with each side, so a signature it relays does not verify, even if it knows the fingerprint and
  rewrites the request.
- The request is a hash, so the node reveals its key only to someone who already knows its fingerprint.
  Ordinary connections stay anonymous: the network does not ask peers for identities. Pinning
  is for the connections an operator chose on purpose: their own nodes, or a friend's.
- ML-DSA-65, as for transactions (ADR 0002): the authentication stays post-quantum too.

**Consequences.**
- An answer is 5,261 bytes plus one signing (about 1.3 ms). The dialler asks for it on its pinned connections
  only, but the answering node signs for whoever asks with its fingerprint, which is public for a seed. So a
  node answers at most once a second per network group and 20 times a second in all (changed 2026-12-20,
  `crates/ltr-p2p/src/authbudget.rs`: at most 2.6 % of its message thread) and closes a connection over that
  limit. An attacker with addresses in many network groups can keep that budget spent and so deny
  authentication to honest diallers for as long as it keeps asking; it cannot stall the node.
- A node with v2 disabled cannot pin peers; it refuses to start with pins.
- The identity file is a secret, like the wallet's keys: copying it lets the copy pass as the node.
