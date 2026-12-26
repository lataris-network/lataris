//! The vectors of `scripts/vectors/p2pool_ref.py`, the independent Python reference written from
//! `docs/design/p2pool.md`: every value it computes, this crate computes the same (§18.10).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_panics_doc
)]

use ltr_consensus::pow::{U256, U512};
use ltr_consensus::validation::median_time_past;
use ltr_crypto::{Hash256, merkle_root, sha256};
use ltr_p2pool::coinbase;
use ltr_p2pool::params::{ChainParams, StartBlock, genesis_bits_for_rate};
use ltr_p2pool::share::{commitment, decode_message, witness_item};
use ltr_p2pool::split::{SplitInput, Window, k_eff, share_credits, split_with_points};
use ltr_p2pool::target::{self, Schedule};
use ltr_p2pool::{MainParent, PayoutLock, ShareChain, ShareData};
use ltr_primitives::{BlockHash, Encode, Network};
use serde_json::Value;

fn doc() -> Value {
    serde_json::from_str(include_str!("../../../testdata/p2pool/p2pool.json")).expect("json")
}

fn bytes(v: &Value) -> Vec<u8> {
    hex::decode(v.as_str().expect("hex")).expect("hex")
}

fn h256(v: &Value) -> Hash256 {
    Hash256::from_slice(&bytes(v)).expect("32 bytes")
}

fn lock(v: &Value) -> PayoutLock {
    let b = bytes(v);
    assert_eq!(b.len(), 34);
    assert_eq!(b[1], 32);
    PayoutLock::new(b[0], b[2..].try_into().unwrap()).expect("payout lock")
}

fn big(v: &Value) -> U256 {
    v.as_str().expect("decimal").parse().expect("U256")
}

fn u(v: &Value) -> u64 {
    v.as_u64().expect("u64")
}

fn u32_(v: &Value) -> u32 {
    u32::try_from(u(v)).expect("u32")
}

/// How many seconds behind the schedule.
fn behind(v: &Value) -> i32 {
    i32::try_from(v.as_i64().expect("a number")).expect("i32")
}

fn data(v: &Value) -> ShareData {
    ShareData {
        parent: h256(&v["parent"]),
        height: u(&v["height"]),
        uncles: v["uncles"].as_array().unwrap().iter().map(h256).collect(),
        payout: lock(&v["payout"]),
        coinbase_value: u(&v["coinbase_value"]),
        share_bits: u32_(&v["share_bits"]),
        behind: behind(&v["behind"]),
        latest_time: u(&v["latest_time"]),
    }
}

fn list<'a>(d: &'a Value, key: &str) -> &'a Vec<Value> {
    let l = d[key].as_array().expect(key);
    assert!(!l.is_empty(), "{key}");
    l
}

#[test]
fn identifiers_parameters_chain_ids_commitments_and_witness_items() {
    let d = doc();
    for v in list(&d, "identifiers") {
        let (mut params, network) = match v["chain"].as_str().unwrap() {
            "main" => (ChainParams::main(1_000_000), Network::Main),
            "testnet" => (ChainParams::testnet(), Network::Devnet),
            other => panic!("{other}"),
        };
        params.start = v["start"].as_object().map(|s| StartBlock {
            height: u32_(&s["height"]),
            id: BlockHash(h256(&s["hash"])),
        });
        assert_eq!(params.genesis_bits, u32_(&v["genesis_bits"]));
        let genesis = BlockHash(h256(&v["network_genesis"]));
        assert_eq!(genesis, ltr_consensus::params(network).genesis_hash);
        assert_eq!(params.encode(), bytes(&v["params"]));
        let len = if params.start.is_some() { 101 } else { 65 };
        assert_eq!(params.encode().len(), len);
        let cid = params.chain_id(&genesis);
        assert_eq!(cid, h256(&v["chain_id"]));
        let sd = data(&v["data"]);
        assert_eq!(sd.parent, cid, "the first share's parent is the chain id");
        assert_eq!(sd.encode(), bytes(&v["data_hex"]));
        assert_eq!(commitment(&cid, &sd), h256(&v["commitment"]));
        assert_eq!(
            witness_item(&cid, &sd, &bytes(&v["extranonce"])).unwrap(),
            bytes(&v["witness_item"])
        );
    }
    for v in list(&d, "genesis_bits") {
        assert_eq!(genesis_bits_for_rate(u(&v["r0"])), u32_(&v["bits"]), "{v}");
    }
}

#[test]
fn encodings_round_trip_and_out_of_range_fields_are_refused() {
    let d = doc();
    for v in list(&d, "encodings") {
        let b = bytes(&v["hex"]);
        let s = decode_message(&b).expect("decodes");
        assert_eq!(s.encode(), b);
        assert_eq!(s.id(), h256(&v["id"]));
        assert_eq!(s.data, data(&v["data"]));
        assert_eq!(b.len() as u64, u(&v["len"]));
    }
    for v in list(&d, "refused") {
        assert!(
            decode_message(&bytes(&v["hex"])).is_err(),
            "{} decoded",
            v["name"]
        );
    }
}

#[test]
fn share_targets_on_generated_chains_and_at_asert_edges() {
    let d = doc();
    for c in list(&d, "targets") {
        let params = ChainParams::with_genesis_bits(u32_(&c["genesis_bits"]));
        let header_bits = u32_(&c["header_bits"]);
        let times: Vec<u64> = c["times"].as_array().unwrap().iter().map(u).collect();
        let mut schedules = vec![Schedule::first(&params, times[0])];
        for (i, time) in times.iter().enumerate() {
            let next = schedules[i].after(&params, i as u64 + 1, *time, header_bits);
            schedules.push(next.unwrap());
        }
        for row in c["shares"].as_array().unwrap() {
            let h = u(&row["height"]);
            let i = usize::try_from(h - 1).unwrap();
            assert_eq!(times[i], u(&row["time"]));
            let schedule = schedules[i];
            assert_eq!(schedule.behind, behind(&row["behind"]), "{h}");
            assert_eq!(schedule.latest_time, u(&row["latest_time"]), "{h}");
            let carried = (h >= 2).then_some(schedule.behind);
            let bits = target::share_bits(&params, carried, header_bits).unwrap();
            assert_eq!(bits, u32_(&row["share_bits"]), "{} at {h}", c["name"]);
            assert_eq!(target::weight(bits).unwrap(), big(&row["weight"]));
        }
    }
    for e in list(&d, "target_edges") {
        let params = ChainParams::with_genesis_bits(u32_(&e["genesis_bits"]));
        let carried = Some(behind(&e["behind"]));
        assert_eq!(
            target::asert_bits(&params, carried).unwrap(),
            u32_(&e["asert_bits"])
        );
        assert_eq!(
            target::share_bits(&params, carried, u32_(&e["header_bits"])).unwrap(),
            u32_(&e["share_bits"])
        );
    }
    for s in list(&d, "schedule_steps") {
        let params = ChainParams::with_genesis_bits(u32_(&s["genesis_bits"]));
        let parent = Schedule {
            behind: behind(&s["behind"]),
            latest_time: u(&s["latest_time"]),
        };
        let (height, time) = (u(&s["parent_height"]), u(&s["time"]));
        let child = parent.after(&params, height, time, u32_(&s["header_bits"]));
        let expected = Schedule {
            behind: behind(&s["child"][0]),
            latest_time: u(&s["child"][1]),
        };
        assert_eq!(child, Ok(expected), "{s}");
    }
    for b in list(&d, "most_behind") {
        let params = ChainParams::with_genesis_bits(u32_(&b["genesis_bits"]));
        assert_eq!(target::most_behind(&params), u(&b["seconds"]), "{b}");
    }
    for w in list(&d, "weights") {
        assert_eq!(target::weight(u32_(&w["bits"])).unwrap(), big(&w["weight"]));
    }
    for m in list(&d, "medians") {
        let times: Vec<u64> = m["times"].as_array().unwrap().iter().map(u).collect();
        assert_eq!(median_time_past(&times), u(&m["median"]));
    }
}

fn window_of(v: &Value) -> Window {
    v.as_array()
        .unwrap()
        .iter()
        .map(|c| (lock(&c["lock"]), U512::from(big(&c["weight"]))))
        .collect()
}

#[test]
fn credits_and_windows() {
    let d = doc();
    for c in list(&d, "windows") {
        let divisor = u8::try_from(u(&c["divisor"])).unwrap();
        let mut w = Window::new();
        for s in c["shares"].as_array().unwrap() {
            let uncles: Vec<(PayoutLock, U256)> = s["uncles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| (lock(&x["lock"]), big(&x["weight"])))
                .collect();
            w.add(&share_credits(
                lock(&s["lock"]),
                big(&s["weight"]),
                &uncles,
                divisor,
            ));
        }
        assert_eq!(w, window_of(&c["window"]));
    }
}

#[test]
fn k_eff_steps() {
    let d = doc();
    for v in list(&d, "k_eff") {
        let got = k_eff(
            u16::try_from(u(&v["k"])).unwrap(),
            [4, 2],
            u(&v["blocks"]),
            u32_(&v["mh_parent"]),
            u32_(&v["mh_oldest"]),
        );
        assert_eq!(u64::from(got), u(&v["k_eff"]), "{v}");
    }
}

#[test]
fn splits_and_lotteries() {
    let d = doc();
    for s in list(&d, "splits") {
        let cid = h256(&s["chain_id"]);
        let parent = h256(&s["parent"]);
        let window = (!s["window"].is_null()).then(|| window_of(&s["window"]));
        let input = SplitInput {
            chain_id: &cid,
            parent: &parent,
            window: window.as_ref(),
            finder: lock(&s["finder"]),
            finder_weight: big(&s["w_s"]),
            value: u(&s["v"]),
            k_eff: u16::try_from(u(&s["k_eff"])).unwrap(),
            pot_floor: u(&s["pot_floor"]),
        };
        let (outs, points) = split_with_points(&input).expect("split");
        let want: Vec<(PayoutLock, u64)> = s["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| (lock(&o["lock"]), u(&o["value"])))
            .collect();
        assert_eq!(outs, want, "{}", s["name"]);
        let k = s["info"]["k"]
            .as_str()
            .map_or(0, |k| k.parse::<usize>().unwrap());
        assert_eq!(points.len(), k, "{}", s["name"]);
    }
}

#[test]
fn coinbases_branches_and_trimming() {
    let d = doc();
    for c in list(&d, "coinbases") {
        let outs: Vec<(PayoutLock, u64)> = c["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| (lock(&o["lock"]), u(&o["value"])))
            .collect();
        let tx = coinbase::build(&outs, &bytes(&c["item"]), u32_(&c["mh"]));
        assert_eq!(tx.encode(), bytes(&c["hex"]));
        assert_eq!(tx.txid().0, h256(&c["txid"]));
        assert_eq!(tx.wtxid().0, h256(&c["wtxid"]));
        assert_eq!(tx.weight(), u(&c["weight"]));
    }
    for b in list(&d, "branches") {
        let n = u32::try_from(u(&b["n"])).unwrap();
        let leaves: Vec<Hash256> = (0..n)
            .map(|i| sha256(&[&b"leaf"[..], &i.to_le_bytes()].concat()))
            .collect();
        let path = coinbase::branch(&leaves);
        let want: Vec<Hash256> = b["branch"].as_array().unwrap().iter().map(h256).collect();
        assert_eq!(path, want, "n = {n}");
        assert_eq!(path.len(), coinbase::branch_len(leaves.len()));
        let root = h256(&b["root"]);
        assert_eq!(merkle_root(&leaves), Some(root));
        assert_eq!(coinbase::fold(&leaves[0], &path), root);
    }
    for t in list(&d, "trim") {
        let weights: Vec<u64> = t["weights"].as_array().unwrap().iter().map(u).collect();
        let kept = coinbase::trim(&weights, u(&t["coinbase_weight"]), u(&t["max_weight"]));
        assert_eq!(kept as u64, u(&t["kept"]), "{}", t["name"]);
    }
}

#[test]
fn the_least_a_block_pays_is_the_subsidy_at_its_height() {
    let mut refused = 0;
    for v in list(&doc(), "values") {
        let network = match v["network"].as_str().unwrap() {
            "main" => Network::Main,
            "devnet" => Network::Devnet,
            "regtest" => Network::Regtest,
            other => panic!("{other}"),
        };
        let params = ltr_consensus::params(network);
        let (mh, value) = (u32_(&v["mh"]), u(&v["value"]));
        let main = MainParent {
            height: mh - 1,
            mtp: 0,
            child_bits: params.genesis.header.bits,
            child_seed: params.genesis_hash,
            child_subsidy: params.subsidy(mh).units(),
            after_start: true,
        };
        assert_eq!(main.child_subsidy, u(&v["least"]), "{v}");
        let mut chain = ShareChain::new(ChainParams::testnet(), &params.genesis_hash);
        let first = *chain.chain_id();
        let payout = PayoutLock::new(1, [1; 32]).unwrap();
        let made = chain.next_share(first, &main, payout, vec![], 1, value);
        assert_eq!(made.is_ok(), v["enough"].as_bool().unwrap(), "{v}");
        refused += usize::from(made.is_err());
    }
    assert!(refused >= 20, "{refused}");
}

#[test]
fn every_section_has_vectors() {
    let d = doc();
    let total: usize = d
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_array)
        .map(Vec::len)
        .sum();
    assert!(total >= 160, "{total} vectors");
}
