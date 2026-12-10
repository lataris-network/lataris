//! The faucet's proof-of-work stamp (`ltr-faucet`, `Stamps::verify`): a challenge, an address and
//! a nonce from a client that owes the faucet nothing.
//!
//! The input is a program of operations on one `Stamps` (a known secret, a used-set capped at 3
//! so the `Busy` path is reached), run against a model written from the module's specification:
//! 1. craft a challenge (random part, expiry, difficulty) with a correct tag;
//! 2. verify a crafted challenge with a nonce solved for it (when the difficulty is within 10
//!    bits; else a nonce from the input), an address, a time;
//! 3. verify arbitrary text as the challenge;
//! 4. verify a crafted challenge with one hex digit changed, or cut, or extended.
//!
//! Properties: no panic; the verdict equals the model's, error for error; a stamp that verifies
//! is refused as `Reused` the second time; a changed challenge never verifies.
#![no_main]
use std::collections::HashMap;

use libfuzzer_sys::fuzz_target;
use ltr_crypto::sha256;
use ltr_faucet::stamp::{CHALLENGE_LEN, StampError, Stamps};

const SECRET: [u8; 32] = [0x5E; 32];
const TTL: u64 = 600;
const MAX_USED: usize = 3;
const BODY: usize = 25;

fn zeros(h: &[u8]) -> u32 {
    let mut n = 0;
    for b in h {
        if *b == 0 {
            n += 8;
        } else {
            return n + b.leading_zeros();
        }
    }
    n
}

fn stamp_zeros(challenge: &[u8], address: &str, nonce: u64) -> u32 {
    let mut msg = challenge.to_vec();
    msg.extend_from_slice(address.as_bytes());
    msg.extend_from_slice(&nonce.to_le_bytes());
    zeros(sha256(&msg).as_bytes())
}

fn tag(body: &[u8]) -> [u8; 16] {
    let mut msg = SECRET.to_vec();
    msg.extend_from_slice(body);
    let h = sha256(&msg);
    let mut t = [0u8; 16];
    t.copy_from_slice(&h.as_bytes()[..16]);
    t
}

/// What `verify` must answer, from the specification, and the effect on the used-set.
struct Model {
    min_bits: u8,
    used: HashMap<[u8; 16], u64>,
}

impl Model {
    fn verify(
        &mut self,
        hex_text: &str,
        address: &str,
        nonce: u64,
        now: u64,
    ) -> Result<(), StampError> {
        let bytes = hex::decode(hex_text).map_err(|_| StampError::Malformed)?;
        if bytes.len() != CHALLENGE_LEN {
            return Err(StampError::Malformed);
        }
        let (body, got_tag) = bytes.split_at(BODY);
        if tag(body) != got_tag {
            return Err(StampError::Unknown);
        }
        let mut rand = [0u8; 16];
        rand.copy_from_slice(&body[..16]);
        let expires = u64::from_le_bytes(body[16..24].try_into().expect("8 bytes"));
        let bits = body[24];
        if now > expires {
            return Err(StampError::Expired);
        }
        if bits < self.min_bits || stamp_zeros(&bytes, address, nonce) < u32::from(bits) {
            return Err(StampError::TooEasy);
        }
        if self.used.contains_key(&rand) {
            return Err(StampError::Reused);
        }
        if self.used.len() >= MAX_USED {
            self.used.retain(|_, e| *e >= now);
            if self.used.len() >= MAX_USED {
                return Err(StampError::Busy);
            }
        }
        self.used.insert(rand, expires);
        Ok(())
    }
}

fn text(r: &mut ltr_fuzz::Bytes<'_>, max: usize) -> String {
    let n = usize::from(r.u8()) % (max + 1);
    String::from_utf8_lossy(&(0..n).map(|_| r.u8()).collect::<Vec<_>>()).into_owned()
}

fuzz_target!(|data: &[u8]| {
    let mut r = ltr_fuzz::Bytes::new(data);
    let min_bits = 8 + r.u8() % 3;
    let stamps = Stamps::with_secret(SECRET, min_bits, TTL).with_max_used(MAX_USED);
    assert_eq!(stamps.bits(), min_bits);
    let mut model = Model {
        min_bits,
        used: HashMap::new(),
    };
    let mut crafted: Vec<String> = Vec::new();
    let mut steps = 0;
    while !r.is_empty() && steps < 48 {
        steps += 1;
        let now = 1_800_000_000 + u64::from(r.u16());
        let address = if r.u8() % 2 == 0 {
            "tlt1example".to_owned()
        } else {
            text(&mut r, 40)
        };
        match r.u8() % 4 {
            0 => {
                let mut body = Vec::with_capacity(BODY);
                for _ in 0..16 {
                    body.push(r.u8());
                }
                // Expiry around `now`: some already past, some in the future, some far.
                let expiry = match r.u8() % 4 {
                    0 => now.saturating_sub(u64::from(r.u8())),
                    1 => u64::MAX - u64::from(r.u8()),
                    _ => now + u64::from(r.u16()),
                };
                body.extend_from_slice(&expiry.to_le_bytes());
                let b = r.u8();
                body.push(if b & 0x80 != 0 { b } else { 8 + b % 3 });
                let t = tag(&body);
                body.extend_from_slice(&t);
                crafted.push(hex::encode(body));
            }
            1 | 3 if crafted.is_empty() => {}
            1 => {
                let hex_text = &crafted[usize::from(r.u8()) % crafted.len()];
                let bytes = hex::decode(hex_text).expect("crafted");
                let bits = bytes[BODY - 1];
                let nonce = if bits <= 10 {
                    (0..)
                        .find(|n| stamp_zeros(&bytes, &address, *n) >= u32::from(bits))
                        .expect("solvable")
                } else {
                    r.u64()
                };
                let nonce = nonce.wrapping_add(u64::from(r.u8() % 8 == 0));
                let want = model.verify(hex_text, &address, nonce, now);
                let got = stamps.verify(hex_text, &address, nonce, now);
                assert_eq!(
                    got, want,
                    "verdict differs for {hex_text} {address:?} {nonce} {now}"
                );
                if got.is_ok() {
                    // A stamp pays once.
                    assert_eq!(
                        stamps.verify(hex_text, &address, nonce, now),
                        Err(StampError::Reused)
                    );
                    assert_eq!(
                        model.verify(hex_text, &address, nonce, now),
                        Err(StampError::Reused)
                    );
                }
            }
            2 => {
                let t = text(&mut r, 100);
                // Sometimes valid hex of challenge length with a wrong tag.
                let t = if r.u8() % 2 == 0 {
                    hex::encode(t.as_bytes())
                } else {
                    t
                };
                let nonce = r.u64();
                assert_eq!(
                    stamps.verify(&t, &address, nonce, now),
                    model.verify(&t, &address, nonce, now)
                );
            }
            _ => {
                let hex_text = &crafted[usize::from(r.u8()) % crafted.len()];
                let mut s = hex_text.clone().into_bytes();
                match r.u8() % 3 {
                    0 => {
                        let i = usize::from(r.u8()) % s.len();
                        s[i] = if s[i] == b'0' { b'1' } else { b'0' };
                    }
                    1 => s.truncate(usize::from(r.u8()) % s.len()),
                    _ => s.extend_from_slice(b"00"),
                }
                let changed = String::from_utf8(s).expect("ascii");
                let nonce = r.u64();
                let got = stamps.verify(&changed, &address, nonce, now);
                assert_eq!(got, model.verify(&changed, &address, nonce, now));
                if &changed != hex_text {
                    // Another string is another challenge: its tag does not match.
                    assert!(got.is_err(), "a changed challenge verified: {changed}");
                }
            }
        }
    }
});
