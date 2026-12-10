//! Files the node and the wallet read back from disk (a damaged or tampered disk must give an
//! error, never a crash): block index entries, coins, undo data, wallet records, peers.dat,
//! banlist.dat, mempool.dat and anchors.dat. The first byte picks the format.
#![no_main]
use ltr_chain::BlockEntry;
use ltr_chain::chainstate::decode_undo;
use ltr_consensus::Coin;
use ltr_mempool::Mempool;
use ltr_p2p::addrman::AddrMan;
use ltr_p2p::banlist::BanList;
use ltr_wallet::store::KeyEntry;
use ltr_wallet::TxRecord;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((sel, bytes)) = ltr_fuzz::select(data) else { return };
    match sel % 9 {
        0 => {
            let _ = ltr_fuzz::round_trip::<BlockEntry>(bytes);
        }
        1 => {
            let _ = ltr_fuzz::round_trip::<Coin>(bytes);
        }
        2 => {
            if let Ok(coins) = decode_undo(bytes) {
                assert_eq!(ltr_chain::chainstate::encode_undo(&coins), bytes);
            }
        }
        3 => {
            let _ = ltr_fuzz::round_trip::<KeyEntry>(bytes);
        }
        4 => {
            let _ = ltr_fuzz::round_trip::<TxRecord>(bytes);
        }
        5 => {
            if let Ok(a) = AddrMan::deserialize(bytes, 1_800_000_000) {
                // Whatever loads can be saved and loaded again.
                AddrMan::deserialize(&a.serialize(), 1_800_000_000).expect("reload");
            }
        }
        6 => {
            if let Ok(b) = BanList::deserialize(bytes) {
                BanList::deserialize(&b.serialize()).expect("reload");
            }
        }
        7 => {
            let _ = Mempool::parse_dump(bytes);
        }
        _ => {
            if let Ok(a) = ltr_p2p::anchors::deserialize(bytes) {
                assert!(a.len() <= ltr_p2p::anchors::MAX_ANCHORS);
                assert_eq!(ltr_p2p::anchors::serialize(&a), bytes, "one encoding");
            }
        }
    }
});
