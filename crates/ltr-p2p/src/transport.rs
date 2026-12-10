//! Encrypted transport v2 (SPEC [P2P-12]–[P2P-14], ADR 0009): a hybrid ML-KEM-768 + X25519
//! handshake, an HKDF-SHA256 key schedule, and ChaCha20-Poly1305 packets with rekeying.
//!
//! This module has no I/O of its own beyond the two `read_*` helpers. Every random input comes in
//! through [`InitiatorSecrets`] / [`ResponderSecrets`], so a whole connection can be replayed from
//! fixed bytes (the handshake vector in the tests does exactly that).

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use hkdf::Hkdf;
use ltr_crypto::mlkem::{self, CIPHERTEXT_LEN, DecapsulationKey, ENCAPSULATION_KEY_LEN};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt};
use x25519_dalek::{PublicKey as XPublic, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::wire::{FrameError, MAX_PAYLOAD, RawReceived, ReadState, Received, parse_command};

/// The 12 bytes after the magic that open a v2 handshake ([P2P-14]). The digit makes it an
/// invalid v1 command, so a v1-only node closes the connection instead of misreading it.
pub const V2_TAG: [u8; 12] = *b"v2transport\0";
/// Bytes read from an inbound connection to tell v1 from v2 ([P2P-14]).
pub const PREFIX_LEN: usize = 16;
/// `hello = magic ‖ V2_TAG ‖ X25519 key ‖ ML-KEM-768 encapsulation key` ([P2P-12]).
pub const HELLO_LEN: usize = PREFIX_LEN + 32 + ENCAPSULATION_KEY_LEN;
/// `reply = X25519 key ‖ ML-KEM-768 ciphertext` ([P2P-12]).
pub const REPLY_LEN: usize = 32 + CIPHERTEXT_LEN;
/// Packets per key before rekeying ([P2P-13]).
pub const REKEY_INTERVAL: u64 = 224;
/// The encrypted length field: 4 bytes and a 16-byte tag ([P2P-13]).
pub const LEN_BLOCK: usize = 4 + TAG_LEN;
/// Poly1305 tag length.
pub const TAG_LEN: usize = 16;
/// Largest packet contents: a command and the largest payload ([P2P-13]).
pub const MAX_CONTENTS: usize = 12 + MAX_PAYLOAD;

const SALT: &[u8] = b"LATARIS/p2p/v2";

/// Why a v2 connection was refused or closed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// `hello` does not start with this network's magic and the v2 tag.
    #[error("not a v2 hello for this network")]
    BadPrefix,
    /// A handshake message has the wrong length.
    #[error("handshake message of {got} bytes, expected {expected}")]
    HandshakeLength {
        /// Bytes received.
        got: usize,
        /// Bytes required.
        expected: usize,
    },
    /// The ML-KEM encapsulation key fails the FIPS 203 input check.
    #[error("invalid ML-KEM encapsulation key")]
    InvalidKey,
    /// The X25519 exchange produced all zeros (a low-order point).
    #[error("non-contributory X25519 key")]
    NonContributory,
    /// A packet failed to authenticate: wrong keys, tampering, or reordering.
    #[error("packet failed to authenticate")]
    Authentication,
    /// A packet's contents are shorter than a command or longer than the largest message.
    #[error("packet contents of {0} bytes out of range")]
    PacketLength(usize),
    /// The operating system's random number generator failed.
    #[error("system randomness unavailable")]
    Randomness,
}

fn fill_random(buf: &mut [u8]) -> Result<(), TransportError> {
    getrandom::fill(buf).map_err(|_| TransportError::Randomness)
}

/// The initiator's random inputs: an X25519 secret and an ML-KEM-768 key-generation seed.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct InitiatorSecrets {
    /// X25519 secret scalar (clamped by X25519 itself).
    pub x25519: [u8; 32],
    /// ML-KEM-768 seed `d ‖ z`.
    pub kem_seed: [u8; mlkem::SEED_LEN],
}

impl InitiatorSecrets {
    /// Fresh secrets from the operating system.
    pub fn random() -> Result<Self, TransportError> {
        let mut s = Self {
            x25519: [0; 32],
            kem_seed: [0; mlkem::SEED_LEN],
        };
        fill_random(&mut s.x25519)?;
        fill_random(&mut s.kem_seed)?;
        Ok(s)
    }
}

/// The responder's random inputs: an X25519 secret and the ML-KEM encapsulation randomness `m`.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct ResponderSecrets {
    /// X25519 secret scalar.
    pub x25519: [u8; 32],
    /// ML-KEM `m`.
    pub kem_m: [u8; 32],
}

impl ResponderSecrets {
    /// Fresh secrets from the operating system.
    pub fn random() -> Result<Self, TransportError> {
        let mut s = Self {
            x25519: [0; 32],
            kem_m: [0; 32],
        };
        fill_random(&mut s.x25519)?;
        fill_random(&mut s.kem_m)?;
        Ok(s)
    }
}

/// The initiator between sending `hello` and receiving `reply`.
pub struct Initiator {
    x25519: StaticSecret,
    kem: DecapsulationKey,
    hello: Vec<u8>,
}

impl Initiator {
    /// Build `hello` for the network with `magic` ([P2P-12] step 1).
    pub fn new(magic: [u8; 4], secrets: &InitiatorSecrets) -> Self {
        let x25519 = StaticSecret::from(secrets.x25519);
        let kem = DecapsulationKey::from_seed(&secrets.kem_seed);
        let mut hello = Vec::with_capacity(HELLO_LEN);
        hello.extend_from_slice(&magic);
        hello.extend_from_slice(&V2_TAG);
        hello.extend_from_slice(XPublic::from(&x25519).as_bytes());
        hello.extend_from_slice(kem.encapsulation_key());
        Self { x25519, kem, hello }
    }

    /// The bytes to send.
    pub fn hello(&self) -> &[u8] {
        &self.hello
    }

    /// Process `reply` ([P2P-12] steps 3–4).
    pub fn finish(self, reply: &[u8]) -> Result<Session, TransportError> {
        if reply.len() != REPLY_LEN {
            return Err(TransportError::HandshakeLength {
                got: reply.len(),
                expected: REPLY_LEN,
            });
        }
        let (their_x, ct) = reply.split_at(32);
        let mut x = [0u8; 32];
        x.copy_from_slice(their_x);
        let shared = self.x25519.diffie_hellman(&XPublic::from(x));
        if !shared.was_contributory() {
            return Err(TransportError::NonContributory);
        }
        let ss_k = self
            .kem
            .decapsulate(ct)
            .map_err(|_| TransportError::HandshakeLength {
                got: reply.len(),
                expected: REPLY_LEN,
            })?;
        let (k_i, k_r, session_id) = derive(&ss_k, shared.as_bytes(), &self.hello, reply);
        Ok(Session {
            send: PacketCipher::new(k_i),
            recv: PacketCipher::new(k_r),
            session_id,
        })
    }
}

/// Answer `hello` ([P2P-12] step 2): the reply to send and the session.
pub fn respond(
    magic: [u8; 4],
    hello: &[u8],
    secrets: &ResponderSecrets,
) -> Result<(Vec<u8>, Session), TransportError> {
    if hello.len() != HELLO_LEN {
        return Err(TransportError::HandshakeLength {
            got: hello.len(),
            expected: HELLO_LEN,
        });
    }
    let (prefix, rest) = hello.split_at(PREFIX_LEN);
    if prefix.get(..4) != Some(&magic[..]) || prefix.get(4..) != Some(&V2_TAG[..]) {
        return Err(TransportError::BadPrefix);
    }
    let (their_x, ek) = rest.split_at(32);
    let (ct, ss_k) =
        mlkem::encapsulate(ek, &secrets.kem_m).map_err(|_| TransportError::InvalidKey)?;
    let mut x = [0u8; 32];
    x.copy_from_slice(their_x);
    let ours = StaticSecret::from(secrets.x25519);
    let shared = ours.diffie_hellman(&XPublic::from(x));
    if !shared.was_contributory() {
        return Err(TransportError::NonContributory);
    }
    let mut reply = Vec::with_capacity(REPLY_LEN);
    reply.extend_from_slice(XPublic::from(&ours).as_bytes());
    reply.extend_from_slice(&ct);
    let (k_i, k_r, session_id) = derive(&ss_k, shared.as_bytes(), hello, &reply);
    Ok((
        reply,
        Session {
            send: PacketCipher::new(k_r),
            recv: PacketCipher::new(k_i),
            session_id,
        },
    ))
}

type Key = Zeroizing<[u8; 32]>;

/// [P2P-12] step 4: `(k_I, k_R, session_id)`.
fn derive(ss_k: &[u8; 32], ss_x: &[u8; 32], hello: &[u8], reply: &[u8]) -> (Key, Key, [u8; 32]) {
    let th = Sha256::new()
        .chain_update(hello)
        .chain_update(reply)
        .finalize();
    let mut ikm = Zeroizing::new(Vec::with_capacity(96));
    ikm.extend_from_slice(ss_k);
    ikm.extend_from_slice(ss_x);
    ikm.extend_from_slice(&th);
    let hk = Hkdf::<Sha256>::new(Some(SALT), &ikm[..]);
    let expand = |info: &[u8]| {
        let mut out = Zeroizing::new([0u8; 32]);
        // 32 bytes is far below HKDF-SHA256's limit of 255 × 32, so this cannot fail.
        let _ = hk.expand(info, &mut out[..]);
        out
    };
    let k_i = expand(b"initiator");
    let k_r = expand(b"responder");
    let session_id = *expand(b"session id");
    (k_i, k_r, session_id)
}

/// Both directions of an established v2 connection.
pub struct Session {
    /// Seals what this side sends.
    pub send: PacketCipher,
    /// Opens what this side receives.
    pub recv: PacketCipher,
    /// Shown to the operator so both ends can compare it ([P2P-12]).
    pub session_id: [u8; 32],
}

/// One direction's packet keys ([P2P-13]).
pub struct PacketCipher {
    key: Key,
    /// Index of the next packet in this epoch.
    index: u64,
    /// Epochs completed (rekeys done), for tests and diagnostics.
    epoch: u64,
}

impl PacketCipher {
    fn new(key: Key) -> Self {
        Self {
            key,
            index: 0,
            epoch: 0,
        }
    }

    /// Rekeys done so far.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    fn aead(&self) -> ChaCha20Poly1305 {
        ChaCha20Poly1305::new(&(*self.key).into())
    }

    fn nonce(kind: u32, index: u64) -> Nonce {
        let mut n = [0u8; 12];
        n[..4].copy_from_slice(&kind.to_le_bytes());
        n[4..].copy_from_slice(&index.to_le_bytes());
        Nonce::from(n)
    }

    fn advance(&mut self) {
        self.index += 1;
        if self.index == REKEY_INTERVAL {
            let mut next = Zeroizing::new([0u8; 32]);
            // As in `derive`: a 32-byte expansion cannot fail.
            if let Ok(hk) = Hkdf::<Sha256>::from_prk(&self.key[..]) {
                let _ = hk.expand(b"rekey", &mut next[..]);
            }
            self.key = next; // the old key is wiped as it drops
            self.index = 0;
            self.epoch += 1;
        }
    }

    /// Seal `contents` (`command ‖ payload`) into one packet.
    pub fn seal(&mut self, contents: &[u8]) -> Result<Vec<u8>, TransportError> {
        let len = u32::try_from(contents.len())
            .ok()
            .filter(|l| (12..=MAX_CONTENTS).contains(&(*l as usize)))
            .ok_or(TransportError::PacketLength(contents.len()))?;
        let aead = self.aead();
        let len_block = aead
            .encrypt(&Self::nonce(0, self.index), &len.to_le_bytes()[..])
            .map_err(|_| TransportError::Authentication)?;
        let body = aead
            .encrypt(
                &Self::nonce(1, self.index),
                Payload {
                    msg: contents,
                    aad: &len_block,
                },
            )
            .map_err(|_| TransportError::Authentication)?;
        self.advance();
        let mut out = len_block;
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Seal a v1 frame (as the handler builds them) by its command and payload: the magic,
    /// length and checksum have no place in a v2 packet.
    pub fn seal_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, TransportError> {
        let (Some(command), Some(payload)) = (frame.get(4..16), frame.get(24..)) else {
            return Err(TransportError::PacketLength(frame.len()));
        };
        let mut contents = Vec::with_capacity(12 + payload.len());
        contents.extend_from_slice(command);
        contents.extend_from_slice(payload);
        self.seal(&contents)
    }

    /// Decrypt a length block: the contents length that follows, checked against the bounds.
    /// Does not advance; [`Self::open_body`] does.
    pub fn open_len(&self, block: &[u8; LEN_BLOCK]) -> Result<usize, TransportError> {
        let plain = self
            .aead()
            .decrypt(&Self::nonce(0, self.index), &block[..])
            .map_err(|_| TransportError::Authentication)?;
        let bytes: [u8; 4] = plain
            .as_slice()
            .try_into()
            .map_err(|_| TransportError::Authentication)?;
        let len = u32::from_le_bytes(bytes) as usize;
        if !(12..=MAX_CONTENTS).contains(&len) {
            return Err(TransportError::PacketLength(len));
        }
        Ok(len)
    }

    /// Decrypt the body (`len + 16` bytes) that follows `block`, and advance.
    pub fn open_body(
        &mut self,
        block: &[u8; LEN_BLOCK],
        body: &[u8],
    ) -> Result<Vec<u8>, TransportError> {
        let plain = self
            .aead()
            .decrypt(
                &Self::nonce(1, self.index),
                Payload {
                    msg: body,
                    aad: &block[..],
                },
            )
            .map_err(|_| TransportError::Authentication)?;
        self.advance();
        Ok(plain)
    }
}

/// Read one v2 packet and decode it like a v1 frame ([P2P-13], [P2P-1]), with the largest caps
/// and no handshake rule (for tools and tests).
pub async fn read_packet<R: AsyncRead + Unpin>(
    r: &mut R,
    cipher: &mut PacketCipher,
) -> Result<Received, FrameError> {
    read_packet_with(r, cipher, &mut ReadState::open()).await
}

/// Read one v2 packet from a peer under `state` ([P2P-13], [P2P-1], [P2P-2]). The length is
/// checked against the largest payload `state` allows before the body is read or decrypted; the
/// command's own cap and the handshake rule are checked once the command is known.
pub async fn read_packet_with<R: AsyncRead + Unpin>(
    r: &mut R,
    cipher: &mut PacketCipher,
    state: &mut ReadState,
) -> Result<Received, FrameError> {
    Ok(crate::wire::decoded(
        read_packet_raw(r, cipher, state).await?,
    ))
}

/// [`read_packet_with`], the payload kept undecoded after the handshake.
pub(crate) async fn read_packet_raw<R: AsyncRead + Unpin>(
    r: &mut R,
    cipher: &mut PacketCipher,
    state: &mut ReadState,
) -> Result<RawReceived, FrameError> {
    let mut block = [0u8; LEN_BLOCK];
    r.read_exact(&mut block).await?;
    let len = cipher.open_len(&block)?;
    let allowed = state.max_payload();
    if len.saturating_sub(12) > allowed {
        return Err(FrameError::TooLarge {
            command: "(v2 packet)".into(),
            len: len.saturating_sub(12),
            cap: allowed,
        });
    }
    let mut body = vec![0u8; len.saturating_add(TAG_LEN)];
    r.read_exact(&mut body).await?;
    let mut contents = cipher.open_body(&block, &body)?;
    drop(body);
    let mut cmd = [0u8; 12];
    match contents.get(..12) {
        Some(raw) => cmd.copy_from_slice(raw),
        None => return Err(TransportError::PacketLength(contents.len()).into()),
    }
    let command = parse_command(&cmd)?;
    contents.drain(..12);
    state.take(command, contents, LEN_BLOCK + len + TAG_LEN)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
    use super::*;
    use crate::wire::{Limits, Message, frame};
    use ltr_primitives::Network;

    const MAGIC: [u8; 4] = Network::Regtest.magic();

    fn secrets(n: u8) -> (InitiatorSecrets, ResponderSecrets) {
        (
            InitiatorSecrets {
                x25519: [n; 32],
                kem_seed: [n.wrapping_add(1); 64],
            },
            ResponderSecrets {
                x25519: [n.wrapping_add(2); 32],
                kem_m: [n.wrapping_add(3); 32],
            },
        )
    }

    fn pair(n: u8) -> (Session, Session) {
        let (si, sr) = secrets(n);
        let i = Initiator::new(MAGIC, &si);
        let (reply, r) = respond(MAGIC, i.hello(), &sr).unwrap();
        (i.finish(&reply).unwrap(), r)
    }

    /// `testdata/p2p/v2-handshake.json`, written by the independent Python reference
    /// (`scripts/vectors/transport_ref.py`) from the SPEC text.
    fn vector() -> std::collections::BTreeMap<String, String> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/p2p/v2-handshake.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).expect("read")).expect("parse")
    }

    #[test]
    fn handshake_vector() {
        // covers: [P2P-12] [P2P-13]
        let v = vector();
        let b = |k: &str| hex::decode(&v[k]).expect("hex");
        let arr = |k: &str| -> [u8; 32] { b(k).try_into().expect("32 bytes") };
        let si = InitiatorSecrets {
            x25519: arr("initiator_x25519_secret"),
            kem_seed: b("initiator_kem_seed").try_into().expect("64 bytes"),
        };
        let sr = ResponderSecrets {
            x25519: arr("responder_x25519_secret"),
            kem_m: arr("responder_kem_m"),
        };
        assert_eq!(b("magic"), MAGIC);
        let i = Initiator::new(MAGIC, &si);
        assert_eq!(hex::encode(i.hello()), v["hello"], "hello");
        let (reply, mut r) = respond(MAGIC, i.hello(), &sr).unwrap();
        assert_eq!(hex::encode(&reply), v["reply"], "reply");
        let mut i = i.finish(&reply).unwrap();
        assert_eq!(hex::encode(i.session_id), v["session_id"]);
        assert_eq!(r.session_id, i.session_id);
        assert_eq!(hex::encode(*i.send.key), v["k_initiator"]);
        assert_eq!(hex::encode(*r.send.key), v["k_responder"]);

        let ping = frame(MAGIC, &Message::Ping(7));
        let p0 = i.send.seal_frame(&ping).unwrap();
        assert_eq!(hex::encode(&p0), v["packet_0_initiator_ping_7"]);
        assert_eq!(
            hex::encode(r.send.seal_frame(&ping).unwrap()),
            v["packet_0_responder_ping_7"]
        );
        let mut block = [0u8; LEN_BLOCK];
        block.copy_from_slice(&p0[..LEN_BLOCK]);
        assert_eq!(r.recv.open_len(&block).unwrap(), 20);
        let contents = r.recv.open_body(&block, &p0[LEN_BLOCK..]).unwrap();
        assert_eq!(&contents[..12], b"ping\0\0\0\0\0\0\0\0");
        assert_eq!(contents[12..], 7u64.to_le_bytes());

        // Packets 1..=223 under the first key, then the first one of epoch 1.
        for _ in 1..REKEY_INTERVAL {
            i.send.seal_frame(&ping).unwrap();
        }
        assert_eq!(i.send.epoch(), 1);
        assert_eq!(hex::encode(*i.send.key), v["k_initiator_epoch_1"]);
        assert_eq!(
            hex::encode(i.send.seal_frame(&ping).unwrap()),
            v["packet_224_initiator_ping_7"]
        );
    }

    #[test]
    fn both_sides_agree_and_directions_differ() {
        // covers: [P2P-12]
        let (mut i, mut r) = pair(5);
        assert_eq!(i.session_id, r.session_id);
        let a = i.send.seal(b"ping\0\0\0\0\0\0\0\0abcdefgh").unwrap();
        let b = r.send.seal(b"ping\0\0\0\0\0\0\0\0abcdefgh").unwrap();
        assert_ne!(a, b, "each direction has its own key");
        let mut block = [0u8; LEN_BLOCK];
        block.copy_from_slice(&b[..LEN_BLOCK]);
        assert!(
            r.recv.open_len(&block).is_err(),
            "a side cannot open its own packets"
        );
        block.copy_from_slice(&a[..LEN_BLOCK]);
        assert_eq!(r.recv.open_len(&block).unwrap(), 20);
        assert_eq!(
            r.recv.open_body(&block, &a[LEN_BLOCK..]).unwrap(),
            b"ping\0\0\0\0\0\0\0\0abcdefgh"
        );
        let other = pair(6).0.session_id;
        assert_ne!(other, i.session_id, "fresh secrets, fresh session");
        let _ = &mut i;
    }

    #[test]
    fn tampering_is_detected_anywhere() {
        // covers: [P2P-13]
        let (mut i, r) = pair(7);
        let packet = i.send.seal(b"tx\0\0\0\0\0\0\0\0\0\0payload!").unwrap();
        for pos in 0..packet.len() {
            let mut bad = packet.clone();
            bad[pos] ^= 0x40;
            let mut rr = PacketCipher::new(r.recv.key.clone());
            let mut block = [0u8; LEN_BLOCK];
            block.copy_from_slice(&bad[..LEN_BLOCK]);
            let opened = rr
                .open_len(&block)
                .and_then(|_| rr.open_body(&block, &bad[LEN_BLOCK..]));
            assert_eq!(
                opened,
                Err(TransportError::Authentication),
                "flipped byte {pos}"
            );
        }
    }

    #[test]
    fn reordered_replayed_or_dropped_packets_fail() {
        // covers: [P2P-13]
        let (mut i, mut r) = pair(8);
        let p0 = i
            .send
            .seal(&[&b"ping"[..], &[0; 8], b"00000000"].concat())
            .unwrap();
        let p1 = i
            .send
            .seal(&[&b"ping"[..], &[0; 8], b"11111111"].concat())
            .unwrap();
        let open = |c: &mut PacketCipher, p: &[u8]| {
            let mut block = [0u8; LEN_BLOCK];
            block.copy_from_slice(&p[..LEN_BLOCK]);
            c.open_len(&block)?;
            c.open_body(&block, &p[LEN_BLOCK..])
        };
        assert!(
            open(&mut PacketCipher::new(r.recv.key.clone()), &p1).is_err(),
            "skipped p0"
        );
        open(&mut r.recv, &p0).unwrap();
        assert!(
            open(
                &mut PacketCipher {
                    key: r.recv.key.clone(),
                    index: 1,
                    epoch: 0
                },
                &p0
            )
            .is_err(),
            "replay"
        );
        open(&mut r.recv, &p1).unwrap();
    }

    #[test]
    fn keys_change_every_224_packets_in_step() {
        // covers: [P2P-13]
        let (mut i, mut r) = pair(9);
        let first_key = *i.send.key;
        for n in 0..(3 * REKEY_INTERVAL + 5) {
            let p = i
                .send
                .seal(format!("ping\0\0\0\0\0\0\0\0{n:08}").as_bytes())
                .unwrap();
            let mut block = [0u8; LEN_BLOCK];
            block.copy_from_slice(&p[..LEN_BLOCK]);
            r.recv.open_len(&block).unwrap();
            r.recv.open_body(&block, &p[LEN_BLOCK..]).unwrap();
        }
        assert_eq!((i.send.epoch(), r.recv.epoch()), (3, 3));
        assert_ne!(*i.send.key, first_key);
        assert_eq!(*i.send.key, *r.recv.key);
        // A packet sealed under the first key no longer opens.
        let mut old = PacketCipher::new(Zeroizing::new(first_key));
        let p = old.seal(b"ping\0\0\0\0\0\0\0\0zzzzzzzz").unwrap();
        let mut block = [0u8; LEN_BLOCK];
        block.copy_from_slice(&p[..LEN_BLOCK]);
        assert!(r.recv.open_len(&block).is_err());
    }

    #[test]
    fn handshake_refusals() {
        // covers: [P2P-12] [P2P-14]
        let (si, sr) = secrets(10);
        let i = Initiator::new(MAGIC, &si);
        let hello = i.hello().to_vec();
        // Another network's magic.
        let other = Initiator::new(Network::Devnet.magic(), &si);
        assert_eq!(
            respond(MAGIC, other.hello(), &sr).err(),
            Some(TransportError::BadPrefix)
        );
        // Truncated hello.
        assert!(matches!(
            respond(MAGIC, &hello[..HELLO_LEN - 1], &sr),
            Err(TransportError::HandshakeLength { .. })
        ));
        // An encapsulation key with an unreduced coefficient (0xFFF > q = 3329).
        let mut bad_ek = hello.clone();
        bad_ek[PREFIX_LEN + 32] = 0xFF;
        bad_ek[PREFIX_LEN + 33] |= 0x0F;
        assert_eq!(
            respond(MAGIC, &bad_ek, &sr).err(),
            Some(TransportError::InvalidKey)
        );
        // A low-order X25519 point (zero) in either direction.
        let mut zero_x = hello.clone();
        zero_x[PREFIX_LEN..PREFIX_LEN + 32].fill(0);
        assert_eq!(
            respond(MAGIC, &zero_x, &sr).err(),
            Some(TransportError::NonContributory)
        );
        let (mut reply, _) = respond(MAGIC, &hello, &sr).unwrap();
        reply[..32].fill(0);
        assert_eq!(
            i.finish(&reply).err(),
            Some(TransportError::NonContributory)
        );
    }

    #[test]
    fn a_tampered_handshake_gives_keys_that_do_not_match() {
        // covers: [P2P-12]
        // Changing the ciphertext in flight: ML-KEM's implicit rejection gives the initiator an
        // unrelated secret, so the first packet fails to authenticate.
        let (si, sr) = secrets(11);
        let i = Initiator::new(MAGIC, &si);
        let (mut reply, r) = respond(MAGIC, i.hello(), &sr).unwrap();
        reply[100] ^= 1;
        let mut i = i.finish(&reply).unwrap();
        assert_ne!(i.session_id, r.session_id);
        let p = i.send.seal(b"version\0\0\0\0\0x").unwrap();
        let mut block = [0u8; LEN_BLOCK];
        block.copy_from_slice(&p[..LEN_BLOCK]);
        assert_eq!(r.recv.open_len(&block), Err(TransportError::Authentication));
    }

    #[test]
    fn packet_length_bounds() {
        // covers: [P2P-13]
        let (mut i, _) = pair(12);
        assert_eq!(
            i.send.seal(b"short").err(),
            Some(TransportError::PacketLength(5))
        );
        assert!(
            i.send.seal(&[b'a'; 12]).is_ok(),
            "a command alone is a packet"
        );
    }

    #[tokio::test]
    async fn read_packet_decodes_and_checks_commands() {
        // covers: [P2P-13] [P2P-1]
        let (mut i, mut r) = pair(13);
        let mut wire = i
            .send
            .seal_frame(&frame(MAGIC, &Message::Ping(42)))
            .unwrap();
        wire.extend(i.send.seal(b"BAD\0\0\0\0\0\0\0\0\0").unwrap());
        let mut rd = &wire[..];
        let got = read_packet(&mut rd, &mut r.recv).await.unwrap();
        assert_eq!(got.command, "ping");
        assert!(matches!(got.message, Ok(Some(Message::Ping(42)))));
        assert!(matches!(
            read_packet(&mut rd, &mut r.recv).await,
            Err(FrameError::BadCommand)
        ));
    }

    #[tokio::test]
    async fn a_packet_too_large_for_the_handshake_is_refused_before_its_body_is_read() {
        // covers: [P2P-13] [P2P-2]
        // Review H1: the body (up to 32 MiB) was read and decrypted before any cap was checked.
        let (mut i, mut r) = pair(14);
        let mut contents = b"block\0\0\0\0\0\0\0".to_vec();
        contents.resize(12 + 100_000, 0);
        let sealed = i.send.seal(&contents).unwrap();
        // Only the length block arrives: the reader must refuse without waiting for the body.
        let mut rd = &sealed[..LEN_BLOCK];
        let mut st = ReadState::new(Limits::for_network(Network::Regtest));
        assert!(matches!(
            read_packet_with(&mut rd, &mut r.recv, &mut st).await,
            Err(FrameError::TooLarge { .. })
        ));
    }
}
