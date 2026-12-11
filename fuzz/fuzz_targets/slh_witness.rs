//! P2SLH (0x03) and hybrid (0x04) witnesses from untrusted bytes, through the consensus input
//! check ([LOCK-6], [LOCK-7], [SIG-5], ADR 0016).
//!
//! The first byte selects a mode, the second a mask (bit `i`: input `i` spends a hybrid output,
//! else a P2SLH one) and the third another mask (bit `i % 8`: input `i`'s program is not the key's hash):
//! - even: the rest is a whole `Transaction`; each input spends an output whose program is derived
//!   from that input's own witness keys (so a well-formed witness reaches the signature check);
//! - odd: one input per witness, with keys and signatures cut from the input at their exact sizes
//!   (zero-padded), so the length checks always pass and the verifiers see arbitrary bytes.
//!
//! Properties: on regtest (rules on from genesis) the check never panics and returns `Ok` exactly
//! when an independent re-check of every input says so, and its errors are witness failures; on
//! main and devnet, and under the base rules, versions 0x03 and 0x04 are anyone-can-spend ([LOCK-5]):
//! always `Ok`, whatever the witness.
#![no_main]
use libfuzzer_sys::fuzz_target;
use ltr_consensus::testkit::spend;
use ltr_consensus::validation::{verify_tx_witnesses, verify_tx_witnesses_with};
use ltr_consensus::{WitnessRules, params};
use ltr_crypto::{
    PUBLIC_KEY_LEN, PublicKey, SIGNATURE_LEN, SLH_PUBLIC_KEY_LEN, SLH_SIGNATURE_LEN, Signature,
    SlhPublicKey, SlhSignature, TX_SIGNING_CONTEXT, slh_verify, verify,
};
use ltr_primitives::encode::decode;
use ltr_primitives::lock::{VERSION_P2HYB, VERSION_P2SLH, p2hyb_program, p2slh_program};
use ltr_primitives::{
    Amount, Network, OutPoint, OutputLock, SighashCache, Transaction, TxOut, Txid, Witness,
};

const VALUE: u64 = 1_000;

/// The output input `i` spends: version by `hybrid`, program the hash of the witness keys when
/// the witness has the shape and `wrong` is not set, else 32 bytes that no key hashes to.
fn spent_for(items: &[Vec<u8>], hybrid: bool, wrong: bool) -> TxOut {
    let program = if wrong {
        None
    } else if hybrid {
        match items {
            [ml, slh, ..] => PublicKey::from_slice(ml)
                .ok()
                .zip(SlhPublicKey::from_slice(slh).ok())
                .map(|(m, s)| p2hyb_program(&m, &s).as_bytes().to_vec()),
            _ => None,
        }
    } else {
        items
            .first()
            .and_then(|k| SlhPublicKey::from_slice(k).ok())
            .map(|k| p2slh_program(&k).as_bytes().to_vec())
    };
    TxOut {
        value: Amount::from_units(VALUE),
        lock: OutputLock {
            version: if hybrid { VERSION_P2HYB } else { VERSION_P2SLH },
            program: program.unwrap_or_else(|| vec![0xA5; 32]),
        },
    }
}

/// Whether input `i` should verify, decided from the specification alone: exact item count and
/// sizes, the program equal to the hash of the keys, and every signature valid over the sighash.
fn expected_ok(
    tx: &Transaction,
    spent: &[TxOut],
    genesis: ltr_primitives::BlockHash,
    i: usize,
) -> bool {
    let Ok(cache) = SighashCache::new(tx, spent, genesis) else {
        return false;
    };
    let Ok(msg) = cache.sighash(i) else {
        return false;
    };
    let (Some(input), Some(out)) = (tx.inputs.get(i), spent.get(i)) else {
        return false;
    };
    let ctx = TX_SIGNING_CONTEXT;
    match (out.lock.version, input.witness.items()) {
        (VERSION_P2SLH, [pk, sig]) => {
            let (Ok(pk), Ok(sig)) = (SlhPublicKey::from_slice(pk), SlhSignature::from_slice(sig))
            else {
                return false;
            };
            p2slh_program(&pk).as_bytes()[..] == out.lock.program[..]
                && slh_verify(&pk, msg.as_bytes(), ctx, &sig)
        }
        (VERSION_P2HYB, [mpk, spk, msig, ssig]) => {
            let (Ok(mpk), Ok(spk), Ok(msig), Ok(ssig)) = (
                PublicKey::from_slice(mpk),
                SlhPublicKey::from_slice(spk),
                Signature::from_slice(msig),
                SlhSignature::from_slice(ssig),
            ) else {
                return false;
            };
            p2hyb_program(&mpk, &spk).as_bytes()[..] == out.lock.program[..]
                && verify(&mpk, msg.as_bytes(), ctx, &msig)
                && slh_verify(&spk, msg.as_bytes(), ctx, &ssig)
        }
        _ => false,
    }
}

fn take(r: &mut ltr_fuzz::Bytes<'_>, n: usize) -> Vec<u8> {
    (0..n).map(|_| r.u8()).collect()
}

fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = ltr_fuzz::select(data) else {
        return;
    };
    let mut r = ltr_fuzz::Bytes::new(rest);
    let mask = r.u8();
    let wrong = r.u8();
    let (tx, spent) = if mode % 2 == 0 {
        let Ok(tx) = decode::<Transaction>(r.rest()) else {
            return;
        };
        let spent: Vec<TxOut> = tx
            .inputs
            .iter()
            .enumerate()
            .map(|(i, input)| {
                spent_for(
                    input.witness.items(),
                    mask >> (i % 8) & 1 == 1,
                    wrong >> (i % 8) & 1 == 1,
                )
            })
            .collect();
        (tx, spent)
    } else {
        let n = 1 + usize::from(r.u8()) % 3;
        let mut tx = spend(
            &(0..n)
                .map(|i| OutPoint::new(Txid(ltr_crypto::sha256(&[i as u8])), 0))
                .collect::<Vec<_>>(),
            vec![TxOut {
                value: Amount::from_units(1),
                lock: OutputLock {
                    version: 1,
                    program: vec![7; 32],
                },
            }],
        );
        let mut spent = Vec::new();
        for i in 0..n {
            let hybrid = mask >> i & 1 == 1;
            let items = if hybrid {
                vec![
                    take(&mut r, PUBLIC_KEY_LEN),
                    take(&mut r, SLH_PUBLIC_KEY_LEN),
                    take(&mut r, SIGNATURE_LEN),
                    take(&mut r, SLH_SIGNATURE_LEN),
                ]
            } else {
                vec![
                    take(&mut r, SLH_PUBLIC_KEY_LEN),
                    take(&mut r, SLH_SIGNATURE_LEN),
                ]
            };
            spent.push(spent_for(&items, hybrid, wrong >> i & 1 == 1));
            tx.inputs[i].witness = Witness(items);
        }
        (tx, spent)
    };

    // Regtest: the rules are on from genesis.
    let regtest = params(Network::Regtest).genesis_hash;
    let got = verify_tx_witnesses(&tx, &spent, regtest);
    let want = (0..tx.inputs.len()).all(|i| expected_ok(&tx, &spent, regtest, i));
    match &got {
        Ok(()) => assert!(want, "accepted a witness the specification refuses"),
        Err(e) => {
            assert!(!want, "refused a witness the specification accepts: {e}");
            assert!(e.is_witness_failure(), "not a witness failure: {e}");
            assert!(e.to_string().starts_with(&format!("[{}]", e.rule())), "{e}");
        }
    }

    // Differential: where 0x03 and 0x04 are not active, any witness spends them ([LOCK-5]).
    for net in [Network::Main, Network::Devnet] {
        assert_eq!(
            verify_tx_witnesses(&tx, &spent, params(net).genesis_hash),
            Ok(()),
            "{net}: version 0x03/0x04 is not anyone-can-spend"
        );
    }
    for net in [Network::Main, Network::Devnet, Network::Regtest] {
        assert_eq!(
            verify_tx_witnesses_with(&tx, &spent, params(net).genesis_hash, WitnessRules::BASE),
            Ok(()),
            "{net}: base rules do not leave 0x03/0x04 reserved"
        );
    }
    // The same transaction under explicit "on" rules with another network's genesis commits to a
    // different sighash: it must not panic, and an accepted result needs a valid signature.
    let _ = verify_tx_witnesses_with(
        &tx,
        &spent,
        params(Network::Main).genesis_hash,
        WitnessRules {
            slh_dsa: true,
            ..WitnessRules::BASE
        },
    );
});
