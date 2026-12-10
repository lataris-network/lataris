//! The encrypted transport ([P2P-12]–[P2P-13]) on untrusted bytes. The first byte selects:
//! 0: a `hello` body (after a valid prefix) for the responder: it answers with a reply of the right
//!    size, or refuses the key; it never panics or answers something else;
//! 1: packet contents sealed by one side and opened by the other: they come back exactly, and the
//!    same packet with one flipped bit anywhere is refused without disturbing the stream.
#![no_main]
use ltr_p2p::transport::{
    HELLO_LEN, Initiator, InitiatorSecrets, LEN_BLOCK, REPLY_LEN, ResponderSecrets, TransportError,
    V2_TAG, respond,
};
use ltr_primitives::Network;
use libfuzzer_sys::fuzz_target;

const MAGIC: [u8; 4] = Network::Regtest.magic();

fn responder() -> ResponderSecrets {
    ResponderSecrets {
        x25519: [3; 32],
        kem_m: [4; 32],
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&sel, rest)) = data.split_first() else {
        return;
    };
    if sel % 2 == 0 {
        let mut hello = Vec::with_capacity(HELLO_LEN);
        hello.extend_from_slice(&MAGIC);
        hello.extend_from_slice(&V2_TAG);
        hello.extend_from_slice(rest);
        hello.resize(HELLO_LEN, 0);
        match respond(MAGIC, &hello, &responder()) {
            Ok((reply, _)) => assert_eq!(reply.len(), REPLY_LEN),
            Err(TransportError::InvalidKey | TransportError::NonContributory) => {}
            Err(e) => panic!("unexpected refusal of a well-formed hello: {e}"),
        }
        return;
    }
    let si = InitiatorSecrets {
        x25519: [1; 32],
        kem_seed: [2; 64],
    };
    let init = Initiator::new(MAGIC, &si);
    let (reply, mut r) = respond(MAGIC, init.hello(), &responder()).expect("valid hello");
    let mut i = init.finish(&reply).expect("valid reply");
    let (flip, contents) = rest.split_first().map_or((0, rest), |(f, c)| (*f, c));
    let Ok(packet) = i.send.seal(contents) else {
        assert!(contents.len() < 12, "only contents shorter than a command are refused");
        return;
    };
    let mut bad = packet.clone();
    let at = usize::from(flip) * 7 % packet.len();
    bad[at] ^= 1 << (flip % 8);
    let block_of = |p: &[u8]| -> [u8; LEN_BLOCK] { p[..LEN_BLOCK].try_into().expect("20 bytes") };
    let (bad_block, block) = (block_of(&bad), block_of(&packet));
    // Failures do not advance the stream, so the genuine packet still opens afterwards.
    let tampered = r
        .recv
        .open_len(&bad_block)
        .and_then(|_| r.recv.open_body(&bad_block, &bad[LEN_BLOCK..]));
    assert_eq!(tampered, Err(TransportError::Authentication), "flip at {at}");
    assert_eq!(r.recv.open_len(&block), Ok(contents.len()));
    assert_eq!(r.recv.open_body(&block, &packet[LEN_BLOCK..]).as_deref(), Ok(contents));
});
