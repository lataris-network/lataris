//! Writes a seed corpus of valid objects for every fuzz target into `corpus/<target>/`, so the
//! fuzzer starts from real transactions, blocks and messages instead of random bytes (a valid
//! signed transaction is ~5 KB of structure no mutator would find on its own).
//!
//!   cargo run --release --example seeds        (from fuzz/; scripts/fuzz.sh does this)

use std::net::SocketAddr;
use std::path::Path;

use ltr_chain::BlockEntry;
use ltr_consensus::Coin;
use ltr_consensus::pow::{block_work, target_from_compact};
use ltr_consensus::testkit::{
    TestKey, TestSlhKey, build_block, coinbase, finalize, sign_p2hyb, sign_p2pqh, sign_p2slh,
    spend, tree_signature, tree_witness,
};
use ltr_crypto::mldsa::{TREE_SIGNING_CONTEXT, TX_SIGNING_CONTEXT};
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_p2p::wire::{Inv, InvKind, Message, TimedAddr, Version};
use ltr_primitives::encode::Encode;
use ltr_primitives::ptree::{PolicyLeaf, branch_hash};
use ltr_primitives::{Address, Amount, Block, Network, OutPoint, OutputLock, Transaction, TxOut};
use ltr_wallet::file::{KdfParams, Secrets, seal};
use ltr_wallet::store::KeyEntry;
use ltr_wallet::{Mnemonic, OutputRole, Pslt, TxRecord, TxStatus};

fn put(target: &str, name: &str, bytes: &[u8]) {
    let dir = Path::new("corpus").join(target);
    std::fs::create_dir_all(&dir).expect("corpus dir");
    std::fs::write(dir.join(name), bytes).expect("write seed");
}

fn gh_regtest() -> ltr_primitives::BlockHash {
    ltr_consensus::params(Network::Regtest).genesis_hash
}

fn main() {
    let p = ltr_consensus::params(Network::Regtest);
    let (alice, bob) = (TestKey::new(1), TestKey::new(2));
    let genesis = p.genesis.clone();
    let gh = genesis.hash();

    // A block paying alice, then a signed spend of its coinbase to bob with change.
    let b1 = build_block(
        p,
        &genesis.header,
        1,
        genesis.header.time + 1,
        &alice.lock(),
        Amount::ZERO,
        vec![],
    );
    let cb = b1.txs[0].clone();
    let spent = vec![cb.outputs[0].clone()];
    let mut pay = spend(
        &[OutPoint {
            txid: cb.txid(),
            vout: 0,
        }],
        vec![bob.out(12 * 100_000_000), alice.out(37 * 100_000_000)],
    );
    sign_p2pqh(&mut pay, 0, &alice, &spent, gh);
    let mut b2 = build_block(
        p,
        &b1.header,
        2,
        b1.header.time + 1,
        &bob.lock(),
        Amount::from_units(1),
        vec![pay.clone()],
    );
    finalize(&mut b2);
    let cb2 = coinbase(3, vec![alice.out(50)], b"seed");

    for (i, tx) in [&pay, &cb, &cb2].into_iter().enumerate() {
        put("tx", &format!("tx-{i}"), &tx.encode());
    }
    for (i, b) in [&genesis, &b1, &b2].into_iter().enumerate() {
        put("block", &format!("block-{i}"), &b.encode());
        put("header", &format!("header-{i}"), &b.header.encode());
    }
    for net in [Network::Main, Network::Devnet] {
        let g: &Block = &ltr_consensus::params(net).genesis;
        put(
            "header",
            &format!("genesis-{}", net.name()),
            &g.header.encode(),
        );
    }

    put("output_lock", "p2pqh", &alice.lock().encode());
    let policy = ltr_primitives::MultisigPolicy::new(2, vec![alice.pk.clone(), bob.pk.clone()])
        .expect("policy");
    put("output_lock", "policy-2of2", &policy.to_bytes());
    put(
        "output_lock",
        "p2pqms",
        &ltr_primitives::OutputLock::p2pqms(&policy).encode(),
    );

    // Every P2P message; the first byte selects the command (fuzz_targets/p2p_message.rs).
    let addr: SocketAddr = "127.0.0.1:47433".parse().expect("addr");
    let inv = vec![
        Inv {
            kind: InvKind::Tx,
            hash: pay.wtxid().0,
        },
        Inv {
            kind: InvKind::Block,
            hash: b2.hash().0,
        },
        Inv {
            kind: InvKind::CompactBlock,
            hash: b2.hash().0,
        },
    ];
    let messages = [
        Message::Version(Version {
            protocol: 1,
            services: 1,
            time: 1_800_000_000,
            receiver: addr,
            listen_port: 47433,
            nonce: 7,
            user_agent: "/lataris:0.1.0/".into(),
            start_height: 2,
            relay: true,
        }),
        Message::Verack,
        Message::Ping(1),
        Message::Pong(1),
        Message::GetAddr,
        Message::Addr(vec![TimedAddr {
            time: 1_800_000_000,
            services: 1,
            addr,
        }]),
        Message::Inv(inv.clone()),
        Message::GetData(inv.clone()),
        Message::NotFound(inv),
        Message::GetHeaders {
            locator: vec![b1.hash(), gh],
            stop: ltr_primitives::BlockHash::default(),
        },
        Message::Headers(vec![b1.header, b2.header]),
        Message::Block(Box::new(b2.clone())),
        Message::Tx(Box::new(pay.clone())),
        Message::AuthReq([3; 32]),
        {
            let id = ltr_p2p::identity::Identity::from_seed(&[9; 32]);
            let sid = [5u8; 32];
            Message::Auth(id.answer(
                &sid,
                &ltr_p2p::identity::request_for(&sid, id.fingerprint()),
            ))
        },
        Message::SendCmpct {
            high_bandwidth: true,
            version: 1,
        },
        Message::CmpctBlock(Box::new(ltr_p2p::cmpct::CompactBlock::from_block(&b2, 11))),
        Message::GetBlockTxn(ltr_p2p::cmpct::GetBlockTxn {
            block: b2.hash(),
            indexes: vec![1, 3, 4],
        }),
        Message::BlockTxn(Box::new(ltr_p2p::cmpct::BlockTxn {
            block: b2.hash(),
            txs: vec![pay.clone()],
        })),
    ];
    for (i, m) in messages.iter().enumerate() {
        let mut seed = vec![u8::try_from(i).expect("few")];
        seed.extend_from_slice(&m.payload());
        put("p2p_message", m.command(), &seed);
    }
    put("p2p_message", "auth-empty", &[14]);

    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        let a = Address::from_lock(&alice.lock(), net).expect("address");
        put(
            "address",
            &format!("p2pqh-{}", net.name()),
            a.to_string().as_bytes(),
        );
        let m =
            Address::from_lock(&ltr_primitives::OutputLock::p2pqms(&policy), net).expect("address");
        put(
            "address",
            &format!("p2pqms-{}", net.name()),
            m.to_string().to_uppercase().as_bytes(),
        );
    }
    for (i, s) in ["1.5", "0.00000001", "21000000", "0", "12.50000000"]
        .iter()
        .enumerate()
    {
        put("address", &format!("amount-{i}"), s.as_bytes());
    }

    let words = Mnemonic::from_entropy(&[7; 32]);
    put("mnemonic", "24-words", words.phrase().as_bytes());

    let pslt = Pslt::new(
        gh,
        pay.clone(),
        spent.clone(),
        vec![None],
        vec![OutputRole::Payment, OutputRole::Change],
    )
    .expect("pslt");
    put("pslt", "signed", &pslt.encode());
    put("pslt", "signed-base64", pslt.to_base64().as_bytes());

    let secrets = Secrets::new(Network::Regtest, &words, "", 1_800_000_000);
    let small = KdfParams {
        m_kib: 8,
        t: 1,
        p: 1,
    };
    put(
        "wallet_file",
        "small-kdf",
        &seal(&secrets, "password", small).expect("seal"),
    );

    // Disk formats; the first byte selects the format (fuzz_targets/disk.rs).
    let target = target_from_compact(b2.header.bits).expect("bits");
    let entry = BlockEntry {
        hash: b2.hash(),
        header: b2.header,
        height: 2,
        chainwork: block_work(target) * ltr_consensus::pow::U256::from(3u8),
        status: 1 | 2,
        seq: 5,
        tx_count: 2,
        data_pos: None,
        undo_pos: None,
    };
    let coin = Coin {
        output: cb.outputs[0].clone(),
        height: 1,
        is_coinbase: true,
    };
    let disk: [(u8, Vec<u8>); 9] = [
        (0, entry.encode()),
        (1, coin.encode()),
        (2, ltr_chain::chainstate::encode_undo(&[coin.clone(), coin])),
        (
            3,
            KeyEntry {
                path: None,
                public_key: Some(alice.pk.clone()),
            }
            .encode(),
        ),
        (
            4,
            TxRecord {
                tx: pay.clone(),
                status: TxStatus::Confirmed { height: 2, pos: 1 },
                time: 1_800_000_000,
            }
            .encode(),
        ),
        (5, AddrMan::new([9; 32]).serialize()),
        (6, {
            let mut b = BanList::default();
            b.ban("10.0.0.1".parse().expect("ip"), 1_900_000_000);
            b.serialize()
        }),
        (7, mempool_dump(&pay)),
        (
            8,
            ltr_p2p::anchors::serialize(&["10.1.2.3:47333".parse().expect("addr")]),
        ),
    ];
    for (sel, bytes) in disk {
        let mut seed = vec![sel];
        seed.extend_from_slice(&bytes);
        put("disk", &format!("format-{sel}"), &seed);
    }

    // A valid signature over a message, then the same with another message.
    let msg = b"seed message";
    let sig = alice.sk.sign(msg, TX_SIGNING_CONTEXT).expect("sign");
    for (name, m) in [("valid", &msg[..]), ("other-message", b"another message")] {
        let mut seed = alice.pk.as_bytes().to_vec();
        seed.extend_from_slice(sig.as_bytes());
        seed.extend_from_slice(m);
        put("mldsa", name, &seed);
    }
    // The transport: a real hello body (selector 0) and a ping's contents with a flip position (1).
    let init = ltr_p2p::transport::Initiator::new(
        ltr_primitives::Network::Regtest.magic(),
        &ltr_p2p::transport::InitiatorSecrets {
            x25519: [1; 32],
            kem_seed: [2; 64],
        },
    );
    let mut hello = vec![0u8];
    hello.extend_from_slice(&init.hello()[ltr_p2p::transport::PREFIX_LEN..]);
    put("transport", "hello", &hello);
    let mut ping = vec![1u8, 5];
    ping.extend_from_slice(b"ping\0\0\0\0\0\0\0\0");
    ping.extend_from_slice(&7u64.to_le_bytes());
    put("transport", "ping", &ping);

    // `lataris:` payment links: text for the parse mode (even selector), fields for the build
    // mode (odd selector, fuzz_targets/payment_uri.rs).
    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        let a = Address::from_lock(&alice.lock(), net).expect("address");
        for (i, q) in [
            "",
            "?amount=1.5",
            "?amount=0.00000001&label=Coffee%20shop&message=Thanks%21",
            "?label=%E2%98%95&amount=21000000",
            "?amount=1&amount=2",
            "?req-x=1",
        ]
        .iter()
        .enumerate()
        {
            let mut seed = vec![0u8];
            seed.extend_from_slice(format!("lataris:{a}{q}").as_bytes());
            put("payment_uri", &format!("link-{}-{i}", net.name()), &seed);
        }
    }
    let mut built = vec![1u8 | 0x10, 1];
    built.extend_from_slice(alice.lock().program.as_slice());
    built.extend_from_slice(&150_000_000u64.to_le_bytes());
    built.push(6);
    built.extend_from_slice("Coffee shop and more".as_bytes());
    put("payment_uri", "build-1.5", &built);

    // P2SLH and hybrid spends, valid and signed (fuzz_targets/slh_witness.rs derives each spent
    // output from the witness, with a value of 1,000, as built here); selector 0, mask, wrong-mask.
    let slh = TestSlhKey::new(1);
    let value = |lock| TxOut {
        value: Amount::from_units(1_000),
        lock,
    };
    let po = |i: u8| OutPoint::new(ltr_primitives::Txid(ltr_crypto::sha256(&[i])), 0);
    let spent_slh = vec![value(slh.lock())];
    let mut t = spend(&[po(1)], vec![bob.out(900)]);
    sign_p2slh(&mut t, 0, &slh, &spent_slh, gh_regtest());
    let mut seed = vec![0u8, 0, 0];
    seed.extend_from_slice(&t.encode());
    put("slh_witness", "p2slh", &seed);
    let spent_hyb = vec![value(slh.hybrid_lock(&alice))];
    let mut t = spend(&[po(2)], vec![bob.out(900)]);
    sign_p2hyb(&mut t, 0, &alice, &slh, &spent_hyb, gh_regtest());
    let mut seed = vec![0u8, 1, 0];
    seed.extend_from_slice(&t.encode());
    put("slh_witness", "hybrid", &seed);
    let spent_mixed = vec![value(slh.lock()), value(slh.hybrid_lock(&alice))];
    let mut t = spend(&[po(3), po(4)], vec![bob.out(1_900)]);
    sign_p2slh(&mut t, 0, &slh, &spent_mixed, gh_regtest());
    sign_p2hyb(&mut t, 1, &alice, &slh, &spent_mixed, gh_regtest());
    let mut seed = vec![0u8, 2, 0];
    seed.extend_from_slice(&t.encode());
    put("slh_witness", "mixed", &seed);

    // Policy-tree leaves and paths ([PT-LEAF], [PT-TREE]), and signed spends whose spent outputs
    // fuzz_targets/ptree_witness.rs derives from the witness (value 1,000, version 5, the root);
    // selector 0.
    let carol = TestKey::new(3);
    let secret = [0x42u8; 32];
    let claim = PolicyLeaf::new(
        1,
        vec![bob.pk.clone()],
        0,
        0,
        Some(ltr_crypto::sha256(&secret)),
    )
    .expect("leaf");
    let joint = PolicyLeaf::new(
        2,
        vec![bob.pk.clone(), carol.pk.clone()],
        0x0040_0010,
        0,
        None,
    )
    .expect("leaf");
    put("ptree_leaf", "claim-v1", &claim.to_bytes());
    put("ptree_leaf", "joint-v0", &joint.to_bytes());
    put("ptree_leaf", "path-2", &[[7u8; 32], [9u8; 32]].concat());
    let tree_spend = |leaf: &PolicyLeaf,
                      sibling: &PolicyLeaf,
                      preimage: Option<&[u8]>,
                      signers: &[(usize, &TestKey)],
                      sequence: u32| {
        let root = branch_hash(&leaf.hash(), &sibling.hash());
        let spent = vec![value(OutputLock::policy_tree(&root))];
        let mut t = spend(&[po(5)], vec![bob.out(900)]);
        t.inputs[0].sequence = sequence;
        let mut slots = vec![Vec::new(); leaf.keys().len()];
        for (slot, k) in signers {
            slots[*slot] = tree_signature(
                &t,
                0,
                k,
                &leaf.hash(),
                &spent,
                gh_regtest(),
                TREE_SIGNING_CONTEXT,
            );
        }
        t.inputs[0].witness = tree_witness(leaf, &[sibling.hash()], preimage, slots);
        [&[0u8][..], &t.encode()].concat()
    };
    put(
        "ptree_witness",
        "claim",
        &tree_spend(&claim, &joint, Some(&secret), &[(0, &bob)], 0xFFFF_FFFF),
    );
    put(
        "ptree_witness",
        "joint",
        &tree_spend(&joint, &claim, None, &[(0, &bob), (1, &carol)], 0x0040_0010),
    );
    // Exact-size fields from filler bytes: one P2SLH input, and one hybrid.
    put(
        "slh_witness",
        "exact-p2slh",
        &[&[1u8, 0, 0, 0][..], vec![0x5A; 32 + 7_856].as_slice()].concat(),
    );
    put(
        "slh_witness",
        "exact-hybrid",
        &[
            &[1u8, 1, 0, 0][..],
            vec![0xA5; 1_952 + 32 + 3_309 + 7_856].as_slice(),
        ]
        .concat(),
    );

    // Animated-QR frames of the PSLT above: as lines (0), as a payload to frame and damage (1).
    let lines = ltr_wallet::pslt_frames(&pslt, 300).expect("frames");
    let mut seed = vec![0u8];
    seed.extend_from_slice(lines.join("\n").as_bytes());
    put("pslt_frames", "frames-text", &seed);
    let mut seed = vec![1u8];
    seed.extend_from_slice(&300u16.to_le_bytes());
    seed.extend_from_slice(&0x0000_0003_0001_0000u64.to_le_bytes());
    seed.extend_from_slice(&pslt.encode());
    put("pslt_frames", "payload", &seed);
    let mut seed = vec![2u8];
    seed.extend_from_slice(&4_095u16.to_le_bytes());
    seed.extend_from_slice(&2_499u16.to_le_bytes());
    seed.extend_from_slice(&pslt.encode());
    put("pslt_frames", "bulk", &seed);

    // The faucet stamp: craft one challenge, then verify it with a solved nonce
    // (fuzz_targets/faucet_stamp.rs).
    let mut seed = vec![0u8, 0, 0, 0, 0];
    seed.extend_from_slice(&[0x11; 16]);
    seed.extend_from_slice(&[2, 100, 0, 0]);
    seed.extend_from_slice(&[0, 0, 0, 1, 0, 1]);
    put("faucet_stamp", "craft-and-claim", &seed);
    println!("seed corpus written to fuzz/corpus/");
}

/// A mempool.dat holding one transaction (the format of `Mempool::dump`).
fn mempool_dump(tx: &Transaction) -> Vec<u8> {
    let mut out = b"LTMP".to_vec();
    ltr_primitives::encode::write_compact_size(&mut out, 1);
    out.extend_from_slice(&1_800_000_000u64.to_le_bytes());
    tx.encode_to(&mut out);
    assert!(
        ltr_mempool::Mempool::parse_dump(&out).is_ok(),
        "mempool dump format changed"
    );
    out
}
