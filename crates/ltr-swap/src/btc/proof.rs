//! Proofs that a transaction is in a block, and that the block's header carries proof of work
//! within the network's limit (design §6: "the maker's lock by Merkle proof and header proof of
//! work").

use ltr_crypto::hash::sha256d;

use crate::net::BtcNetwork;

/// A Merkle branch: the transaction's position and its siblings from the leaf up, each in
/// internal byte order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MerkleProof {
    /// The block's height.
    pub block_height: u64,
    /// The transaction's index in the block.
    pub pos: u32,
    /// Sibling hashes, leaf first.
    pub merkle: Vec<[u8; 32]>,
}

/// The double-SHA-256 hash of a header (internal byte order).
pub fn header_hash(header: &[u8; 80]) -> [u8; 32] {
    sha256d(header).to_bytes()
}

fn field32(header: &[u8; 80], at: usize) -> [u8; 32] {
    let mut out = [0u8; 32];
    if let Some(s) = header.get(at..at + 32) {
        out.copy_from_slice(s);
    }
    out
}

fn field4(header: &[u8; 80], at: usize) -> u32 {
    let mut out = [0u8; 4];
    if let Some(s) = header.get(at..at + 4) {
        out.copy_from_slice(s);
    }
    u32::from_le_bytes(out)
}

/// The previous block's hash in `header`.
pub fn header_prev(header: &[u8; 80]) -> [u8; 32] {
    field32(header, 4)
}

/// The Merkle root in `header` (internal byte order).
pub fn header_merkle_root(header: &[u8; 80]) -> [u8; 32] {
    field32(header, 36)
}

/// The timestamp in `header`.
pub fn header_time(header: &[u8; 80]) -> u32 {
    field4(header, 68)
}

fn node(a: &[u8; 32], b: &[u8; 32]) -> [u8; 64] {
    let mut cat = [0u8; 64];
    cat[..32].copy_from_slice(a);
    cat[32..].copy_from_slice(b);
    cat
}

fn parent(a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
    sha256d(&node(a, b)).to_bytes()
}

/// Whether the 64 bytes of an inner node read as a transaction of one input and one output, the
/// only shape a 64-byte transaction (without its witness) has. The tree does not mark its leaves:
/// such a transaction in a block is also the node above two "hashes" its author chose, and the
/// second can be the id of a transaction that is in no block. A real inner node has this shape
/// about once in a thousand million.
fn reads_as_transaction(node: &[u8; 64]) -> bool {
    let byte = |at: usize| node.get(at).copied();
    // Version 4, input count 1, outpoint 36, script length 1, script, sequence 4, output count 1,
    // value 8, script length 1, script, lock time 4: the two scripts share the 4 bytes left.
    let Some(input_script) = byte(41).filter(|s| *s <= 4) else {
        return false;
    };
    let s = usize::from(input_script);
    byte(4) == Some(1) && byte(46 + s) == Some(1) && byte(55 + s) == Some(4 - input_script)
}

/// Whether `proof` takes `txid` to `root`, through no node that could be a transaction itself
/// ([`reads_as_transaction`]).
pub fn verify_merkle(txid: &[u8; 32], proof: &MerkleProof, root: &[u8; 32]) -> bool {
    if proof.merkle.len() > 32
        || (proof.merkle.len() < 32 && u64::from(proof.pos) >> proof.merkle.len() != 0)
    {
        return false;
    }
    let mut h = *txid;
    let mut pos = proof.pos;
    for s in &proof.merkle {
        let above = if pos & 1 == 0 {
            node(&h, s)
        } else {
            node(s, &h)
        };
        if reads_as_transaction(&above) {
            return false;
        }
        h = sha256d(&above).to_bytes();
        pos >>= 1;
    }
    &h == root
}

/// The Merkle branch of the transaction at `pos` among `txids` (all internal byte order): what a
/// source that has the whole block (`bitcoind`) gives.
pub fn merkle_branch(txids: &[[u8; 32]], pos: usize) -> Option<Vec<[u8; 32]>> {
    if pos >= txids.len() {
        return None;
    }
    let mut level = txids.to_vec();
    let mut pos = pos;
    let mut branch = Vec::new();
    while level.len() > 1 {
        let sibling = if pos ^ 1 < level.len() { pos ^ 1 } else { pos };
        branch.push(*level.get(sibling)?);
        level = level
            .chunks(2)
            .map(|p| match p {
                [a, b] => parent(a, b),
                [a] => parent(a, a),
                _ => [0; 32],
            })
            .collect();
        pos >>= 1;
    }
    Some(branch)
}

/// Whether `header`'s hash meets the target of its own `bits`, and that target is no easier than
/// `network`'s proof-of-work limit.
pub fn header_pow_ok(header: &[u8; 80], network: BtcNetwork) -> bool {
    let (Some(target), Some(limit)) = (
        compact_to_target(field4(header, 72)),
        compact_to_target(network.pow_limit_bits()),
    ) else {
        return false;
    };
    if target > limit || target == [0; 32] {
        return false;
    }
    let mut hash = header_hash(header);
    hash.reverse();
    hash <= target
}

/// [`header_pow_ok`], and the header's target no easier than `network`'s work floor
/// ([`BtcNetwork::work_floor_bits`]): what a header must show to count toward the confirmations
/// of a lock read from servers the user does not run.
pub fn header_work_ok(header: &[u8; 80], network: BtcNetwork) -> bool {
    let (Some(target), Some(floor)) = (
        compact_to_target(field4(header, 72)),
        compact_to_target(network.work_floor_bits()),
    ) else {
        return false;
    };
    target <= floor && header_pow_ok(header, network)
}

/// The 256-bit target of a compact `bits`, big-endian; `None` if negative or overflowing.
pub fn compact_to_target(bits: u32) -> Option<[u8; 32]> {
    let exponent = usize::try_from(bits >> 24).ok()?;
    let mantissa = bits & 0x007f_ffff;
    if bits & 0x0080_0000 != 0 && mantissa != 0 {
        return None;
    }
    let m = mantissa.to_be_bytes(); // [0, b1, b2, b3]
    let mut out = [0u8; 32];
    if exponent <= 3 {
        let shifted = mantissa >> (8 * (3 - exponent));
        out[28..].copy_from_slice(&shifted.to_be_bytes());
        return Some(out);
    }
    // The three mantissa bytes go at bytes 32 − exponent .. 35 − exponent.
    for (i, b) in m.iter().skip(1).enumerate() {
        let at = (32 + i).checked_sub(exponent)?;
        match out.get_mut(at) {
            Some(slot) => *slot = *b,
            None if *b == 0 => {}
            None => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::btc::tx::txid_from_hex;

    /// Block 100,000 of Bitcoin's main chain.
    pub(crate) fn block_100000() -> ([u8; 80], Vec<[u8; 32]>) {
        let mut h = Vec::new();
        h.extend_from_slice(&1u32.to_le_bytes());
        h.extend_from_slice(
            &txid_from_hex("000000000002d01c1fccc21636b607dfd930d31d01c3a62104612a1719011250")
                .unwrap(),
        );
        h.extend_from_slice(
            &txid_from_hex("f3e94742aca4b5ef85488dc37c06c3282295ffec960994b2c0d5ac2a25a95766")
                .unwrap(),
        );
        h.extend_from_slice(&1_293_623_863u32.to_le_bytes());
        h.extend_from_slice(&0x1b04_864cu32.to_le_bytes());
        h.extend_from_slice(&274_148_111u32.to_le_bytes());
        let txids = [
            "8c14f0db3df150123e6f3dbbf30f8b955a8249b62ac1d1ff16284aefa3d06d87",
            "fff2525b8931402dd09222c50775608f75787bd2b87e56995a7bdd30f79702c4",
            "6359f0868171b1d194cbee1af2f16ea598ae8fad666d9b012c8ed2b79a236ec4",
            "e9a66845e05d5abc0ad04ec80f774a7e585c6e8db975962d069a522137b80c1d",
        ]
        .iter()
        .map(|t| txid_from_hex(t).unwrap())
        .collect();
        (h.try_into().unwrap(), txids)
    }

    #[test]
    fn merkle_proof_mainnet_block_100000() {
        let (header, txids) = block_100000();
        assert_eq!(
            crate::btc::tx::txid_to_hex(&header_hash(&header)),
            "000000000003ba27aa200b1cecaad478d2b00432346c3f1f3986da1afd33e506"
        );
        assert!(header_pow_ok(&header, BtcNetwork::Main));
        let root = header_merkle_root(&header);
        for (pos, txid) in txids.iter().enumerate() {
            let proof = MerkleProof {
                block_height: 100_000,
                pos: u32::try_from(pos).unwrap(),
                merkle: merkle_branch(&txids, pos).unwrap(),
            };
            assert!(verify_merkle(txid, &proof, &root), "tx {pos}");
            let mut wrong = proof.clone();
            wrong.pos ^= 1;
            assert!(!verify_merkle(txid, &wrong, &root));
        }
        assert_eq!(header_time(&header), 1_293_623_863);
    }

    /// A 64-byte transaction reads as the inner node above two hashes: its last 32 bytes could be
    /// the id of a transaction that is in no block, one level below the real leaves.
    #[test]
    fn a_leaf_below_a_transaction_is_not_in_the_block() {
        let made_up = [0xAB; 32];
        // version, one input (36 bytes of outpoint, no script, sequence), one output of 8 + 1 + 4
        // bytes, lock time: 64 bytes whose second half is the made-up id.
        for script_len in 0..=4usize {
            let mut tx = [0x11u8; 64];
            tx[32..].copy_from_slice(&made_up);
            tx[4] = 1;
            tx[41] = u8::try_from(script_len).unwrap();
            tx[46 + script_len] = 1;
            tx[55 + script_len] = u8::try_from(4 - script_len).unwrap();
            let left: [u8; 32] = tx[..32].try_into().unwrap();
            let leaf: [u8; 32] = tx[32..].try_into().unwrap();
            let real = sha256d(&tx).to_bytes();
            let txids = [[7u8; 32], real];
            let root = parent(&txids[0], &real);
            let honest = MerkleProof {
                block_height: 1,
                pos: 1,
                merkle: vec![txids[0]],
            };
            assert!(verify_merkle(&real, &honest, &root), "the transaction is");
            let below = MerkleProof {
                block_height: 1,
                pos: 3,
                merkle: vec![left, txids[0]],
            };
            assert!(!verify_merkle(&leaf, &below, &root), "script {script_len}");
        }
    }

    #[test]
    fn odd_count_duplicates_last() {
        let txids = vec![[1u8; 32], [2; 32], [3; 32]];
        let b = merkle_branch(&txids, 2).unwrap();
        assert_eq!(b[0], [3; 32], "the last hash pairs with itself");
        assert!(merkle_branch(&txids, 3).is_none());
    }

    #[test]
    fn pow_rejects_easy_bits_on_main() {
        let (mut header, _) = block_100000();
        // A header that meets regtest's easy target proves nothing on main.
        header[72..76].copy_from_slice(&0x207f_ffffu32.to_le_bytes());
        let mut nonce = 0u32;
        while !header_pow_ok(&header, BtcNetwork::Regtest) {
            nonce += 1;
            header[76..80].copy_from_slice(&nonce.to_le_bytes());
        }
        assert!(!header_pow_ok(&header, BtcNetwork::Main));
    }

    #[test]
    fn the_work_floor_on_main_is_a_sixteenth_of_block_840000s_difficulty() {
        // Difficulty is diff1's target over the target: compare 16 × target(840,000) with the floor.
        let floor = compact_to_target(BtcNetwork::Main.work_floor_bits()).unwrap();
        let at_840000 = compact_to_target(0x1703_4219).unwrap();
        let mut times16 = [0u8; 32];
        let mut carry = 0u16;
        for i in (0..32).rev() {
            let v = u16::from(at_840000[i]) * 16 + carry;
            times16[i] = (v & 0xff) as u8;
            carry = v >> 8;
        }
        assert_eq!(floor, times16);
        // An old block's work met the limit but is no longer enough for a lock's confirmations.
        let (header, _) = block_100000();
        assert!(header_pow_ok(&header, BtcNetwork::Main));
        assert!(!header_work_ok(&header, BtcNetwork::Main));
        for n in [BtcNetwork::Testnet, BtcNetwork::Signet, BtcNetwork::Regtest] {
            assert_eq!(n.work_floor_bits(), n.pow_limit_bits());
        }
    }

    #[test]
    fn compact_targets() {
        let t = compact_to_target(0x1d00_ffff).unwrap();
        assert_eq!(
            hex::encode(t),
            "00000000ffff0000000000000000000000000000000000000000000000000000"
        );
        assert!(compact_to_target(0x0480_0001).is_none(), "negative");
        assert_eq!(
            compact_to_target(0x0480_0000),
            Some([0; 32]),
            "zero, not negative (as Bitcoin Core)"
        );
        assert!(compact_to_target(0xff12_3456).is_none(), "overflow");
        let t = compact_to_target(0x207f_ffff).unwrap();
        assert_eq!(&t[..3], &[0x7f, 0xff, 0xff]);
    }
}
