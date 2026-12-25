//! The messages of §8.2 against the independent reference (`scripts/vectors/p2pool_ref.py`), exact decoding of damaged
//! payloads, what a forged count makes the decoder allocate, and the encrypted connection that carries them.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

use ltr_crypto::{Hash256, sha256};
use ltr_p2p::transport::{Initiator, InitiatorSecrets};
use ltr_p2p::wire::{TimedAddr, Version};
use ltr_p2pool::ShareId;
use ltr_p2pool::net::conn::{self, ConnError, Gate, Receiver, Sender, contents};
use ltr_p2pool::net::message::{
    MAX_ANSWER, MAX_MAIN_HEADERS, MAX_SHARE_LOCATOR, MAX_SHAREINV, Message, PROTOCOL, RawBlock,
    largest_payload, payload_cap,
};
use ltr_p2pool::share::decode_message;
use ltr_primitives::{Block, BlockHash, Encode, Network, decode};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, ReadHalf, WriteHalf, duplex, split};

const NET: Network = Network::Regtest;

fn doc() -> Value {
    serde_json::from_str(include_str!("../../../testdata/p2pool/messages.json")).unwrap()
}

fn bytes(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().unwrap()).unwrap()
}

fn hash(v: &Value) -> Hash256 {
    v.as_str().unwrap().parse().unwrap()
}

fn ids(n: usize) -> Vec<ShareId> {
    (0..u32::try_from(n).unwrap())
        .map(|i| sha256(&[&b"id"[..], &i.to_le_bytes()].concat()))
        .collect()
}

fn version() -> Version {
    Version {
        protocol: PROTOCOL,
        services: 0,
        time: 1_800_000_000,
        receiver: "127.0.0.1:1".parse().unwrap(),
        listen_port: 2,
        nonce: 3,
        user_agent: "/test:0/".into(),
        start_height: 4,
        relay: true,
    }
}

/// One message of each kind.
fn one_of_each() -> Vec<Message> {
    let d = doc();
    let w = &d["whole"][1];
    let share = Box::new(decode_message(&bytes(&w["share"])).unwrap());
    let whole = decode::<Block>(&bytes(&w["block"])).unwrap();
    let block = RawBlock::new(&whole);
    vec![
        Message::Version(version()),
        Message::Verack,
        Message::Ping(5),
        Message::Pong(6),
        Message::GetAddr,
        Message::Addr(vec![TimedAddr {
            time: 7,
            services: 0,
            addr: "10.1.2.3:4".parse().unwrap(),
        }]),
        Message::ShareInv(ids(2)),
        Message::GetShares {
            locator: ids(3),
            stop: Hash256::ZERO,
        },
        Message::Shares(ids(1)),
        Message::Share(share.clone()),
        Message::GetFullBlock(share.id()),
        Message::GetMainHeaders {
            last: BlockHash(ids(1)[0]),
            most: 7,
        },
        Message::MainHeaders {
            last: whole.header.hash(),
            headers: Some(vec![share.header, whole.header]),
        },
        Message::MainHeaders {
            last: whole.header.hash(),
            headers: None,
        },
        Message::GetMainBlock(BlockHash(ids(1)[0])),
        Message::MainBlock(block.clone()),
        Message::FullBlock(share, block),
    ]
}

#[test]
fn every_message_is_encoded_as_the_reference_does() {
    let d = doc();
    for v in d["lists"].as_array().unwrap() {
        let n = usize::try_from(v["ids"].as_u64().unwrap()).unwrap();
        let m = match v["command"].as_str().unwrap() {
            "shareinv" => Message::ShareInv(ids(n)),
            "shares" => Message::Shares(ids(n)),
            _ => Message::GetShares {
                locator: ids(n),
                stop: hash(&v["stop"]),
            },
        };
        let b = m.encode();
        assert_eq!(
            (b.len() as u64, m.size()),
            (v["len"].as_u64().unwrap(), b.len()),
            "{v}"
        );
        assert_eq!(sha256(&b), hash(&v["sha256"]), "{v}");
        if !v["hex"].is_null() {
            assert_eq!(b, bytes(&v["hex"]));
        }
        assert!(b.len() <= payload_cap(m.command(), NET).unwrap(), "{v}");
        assert_eq!(Message::decode(m.command(), &b), Ok(Some(m)));
    }
    for v in d["whole"].as_array().unwrap() {
        let b = bytes(&v["fullblock"]);
        let Ok(Some(Message::FullBlock(share, block))) = Message::decode("fullblock", &b) else {
            panic!("{v}");
        };
        assert_eq!(share.encode(), bytes(&v["share"]));
        assert_eq!(block.read().unwrap().encode(), bytes(&v["block"]));
        assert_eq!(share.id(), hash(&v["id"]));
        assert_eq!(
            Message::decode("mainblock", &bytes(&v["block"])),
            Ok(Some(Message::MainBlock(block.clone())))
        );
        let m = Message::FullBlock(share, block);
        assert_eq!((m.encode(), m.size()), (b.clone(), b.len()));
    }
    for v in d["getmainhdrs"].as_array().unwrap() {
        let m = Message::GetMainHeaders {
            last: BlockHash(hash(&v["last"])),
            most: u8::try_from(v["most"].as_u64().unwrap()).unwrap(),
        };
        assert_eq!(m.encode(), bytes(&v["hex"]));
        assert_eq!(Message::decode(m.command(), &m.encode()), Ok(Some(m)));
    }
    for v in d["mainhdrs"].as_array().unwrap() {
        let b = bytes(&v["hex"]);
        let m = Message::decode("mainhdrs", &b).unwrap().unwrap();
        assert_eq!(m.encode(), b);
        let Message::MainHeaders { last, headers } = m else {
            panic!("{v}");
        };
        assert_eq!(last.0, hash(&v["last"]));
        let ids = headers.map(|h| h.iter().map(|h| h.hash().0).collect::<Vec<Hash256>>());
        let want = v["ids"].as_array().map(|a| a.iter().map(hash).collect());
        assert_eq!(ids, want);
    }
}

#[test]
fn every_payload_the_reference_refuses_is_refused() {
    let d = doc();
    let refused = d["refused"].as_array().unwrap();
    assert!(refused.len() >= 34);
    for v in refused {
        let command = v["command"].as_str().unwrap();
        assert!(
            Message::decode(command, &bytes(&v["hex"])).is_err(),
            "{command}: {}",
            v["name"]
        );
    }
}

#[test]
fn decoding_is_exact_for_every_command() {
    for m in one_of_each() {
        let b = m.encode();
        let command = m.command();
        assert!(command.len() <= 12);
        assert_eq!(Message::decode(command, &b), Ok(Some(m.clone())));
        let longer = [b.clone(), vec![0]].concat();
        assert!(
            Message::decode(command, &longer).is_err(),
            "{command}: a byte more"
        );
        for cut in [1, b.len() / 2] {
            if (1..=b.len()).contains(&cut) {
                let r = Message::decode(command, &b[..b.len() - cut]);
                assert!(r.is_err(), "{command}: {cut} bytes fewer");
            }
        }
    }
    assert_eq!(
        Message::decode("fancynew", &[1, 2, 3]),
        Ok(None),
        "unknown: skipped"
    );
    assert_eq!(payload_cap("fancynew", NET), None);
    // The caps are the lengths of the fullest messages.
    let most = |m: &Message| assert_eq!(m.encode().len(), payload_cap(m.command(), NET).unwrap());
    most(&Message::ShareInv(ids(MAX_SHAREINV)));
    most(&Message::Shares(ids(MAX_ANSWER)));
    most(&Message::GetShares {
        locator: ids(MAX_SHARE_LOCATOR),
        stop: Hash256::ZERO,
    });
    let header = decode::<Block>(&bytes(&doc()["whole"][1]["block"]))
        .unwrap()
        .header;
    most(&Message::MainHeaders {
        last: header.hash(),
        headers: Some(vec![header; MAX_MAIN_HEADERS.into()]),
    });
}

type Rx = Receiver<ReadHalf<DuplexStream>>;
type Tx = Sender<WriteHalf<DuplexStream>>;

async fn pair(
    a_chain: ShareId,
    b_chain: ShareId,
) -> (Result<(Rx, Tx), ConnError>, Result<(Rx, Tx), ConnError>) {
    let (a, b) = duplex(1 << 16);
    let (ar, aw) = split(a);
    let (br, bw) = split(b);
    tokio::join!(
        conn::initiate(ar, aw, &a_chain, NET),
        conn::answer(br, bw, &b_chain, NET)
    )
}

#[tokio::test(start_paused = true)]
async fn messages_travel_encrypted_both_ways() {
    let chain = sha256(b"chain");
    let (a, b) = pair(chain, chain).await;
    let ((mut ar, mut aw), (mut br, mut bw)) = (a.unwrap(), b.unwrap());
    let gate = Gate::new(NET, false);
    for m in one_of_each() {
        aw.write(contents(&m)).await.unwrap();
        assert_eq!(br.read(&gate).await.unwrap().unwrap().0, m);
        bw.write(contents(&m)).await.unwrap();
        assert_eq!(ar.read(&gate).await.unwrap().unwrap().0, m);
    }
}

#[tokio::test(start_paused = true)]
async fn a_node_of_another_chain_or_of_lataris_does_not_get_in() {
    let (ours, other) = (sha256(b"chain"), sha256(b"another chain"));
    let (a, b) = pair(other, ours).await;
    assert!(
        matches!(b, Err(ConnError::Frame(_))),
        "the first four bytes differ"
    );
    assert!(a.is_err(), "the other side is hung up on");

    // A Lataris node of the same network, whose first packet is a v2 hello with the network's own magic, and a v1 one.
    for first in [
        Initiator::new(NET.magic(), &InitiatorSecrets::random().unwrap())
            .hello()
            .to_vec(),
        ltr_p2p::wire::frame(NET.magic(), &ltr_p2p::wire::Message::Version(version())),
    ] {
        let (mut theirs, ours_end) = duplex(1 << 16);
        let (r, w) = split(ours_end);
        theirs.write_all(&first).await.unwrap();
        assert!(matches!(
            conn::answer(r, w, &ours, NET).await,
            Err(ConnError::Frame(_))
        ));
        let mut said = Vec::new();
        theirs.read_to_end(&mut said).await.unwrap();
        assert!(said.is_empty(), "nothing is answered");
    }
}

#[tokio::test(start_paused = true)]
async fn a_peer_that_says_nothing_during_the_setup_is_given_up() {
    let (_silent, end) = duplex(1 << 16);
    let (r, w) = split(end);
    assert!(matches!(
        conn::answer(r, w, &sha256(b"chain"), NET).await,
        Err(ConnError::Stalled)
    ));
    let (_silent, end) = duplex(1 << 16);
    let (r, w) = split(end);
    assert!(matches!(
        conn::initiate(r, w, &sha256(b"chain"), NET).await,
        Err(ConnError::Stalled)
    ));
}

#[tokio::test(start_paused = true)]
async fn before_the_handshake_a_packet_is_small_and_afterwards_each_command_has_its_cap() {
    let chain = sha256(b"chain");
    let gate = Gate::new(NET, false);
    // Larger than any handshake message: refused by its length, before the body is read.
    let (a, b) = pair(chain, chain).await;
    let ((_ar, mut aw), (mut br, _bw)) = (a.unwrap(), b.unwrap());
    aw.write(contents(&Message::ShareInv(ids(200))))
        .await
        .unwrap();
    assert!(matches!(br.read(&gate).await, Err(ConnError::Frame(_))));

    let (a, b) = pair(chain, chain).await;
    let ((_ar, mut aw), (mut br, _bw)) = (a.unwrap(), b.unwrap());
    aw.write(contents(&Message::Verack)).await.unwrap();
    br.read(&gate).await.unwrap();
    aw.write(contents(&Message::ShareInv(ids(200))))
        .await
        .unwrap();
    assert!(br.read(&gate).await.unwrap().is_some());
    // A ping of 9 bytes; an unknown command, skipped while it is small.
    let raw = |command: &[u8], len: usize| {
        let mut c = [0u8; 12];
        c[..command.len()].copy_from_slice(command);
        [c.to_vec(), vec![0; len]].concat()
    };
    aw.write(raw(b"fancynew", 4_096)).await.unwrap();
    assert!(br.read(&gate).await.unwrap().is_none());
    aw.write(raw(b"ping", 9)).await.unwrap();
    assert!(matches!(br.read(&gate).await, Err(ConnError::Frame(_))));
}

#[tokio::test(start_paused = true)]
async fn a_peer_waits_while_what_it_sent_is_not_handled() {
    let chain = sha256(b"chain");
    let (a, b) = pair(chain, chain).await;
    let ((_ar, mut aw), (mut br, _bw)) = (a.unwrap(), b.unwrap());
    let gate = Gate::new(NET, false);
    let room = largest_payload(NET).max(conn::PEER_RECEIVE_BUDGET) / 1_024;
    let sender = tokio::spawn(async move {
        for i in 0..room as u64 + 2 {
            aw.write(contents(&Message::Ping(i))).await.unwrap();
        }
        aw
    });
    let mut held = Vec::new();
    let wait = std::time::Duration::from_secs(5);
    while let Ok(m) = tokio::time::timeout(wait, br.read(&gate)).await {
        held.push(m.unwrap().unwrap());
    }
    assert_eq!(held.len(), room, "each counts 1 KiB, however short");
    drop(sender);
}
