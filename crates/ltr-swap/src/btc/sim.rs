//! An in-memory Bitcoin chain for the engine's unit tests (the end-to-end tests use a real
//! `bitcoind`). It checks what a swap depends on: P2WPKH and HTLC witnesses with BIP143 low-S
//! signatures, the hash lock, `nLockTime` against the tip's median time past, value
//! conservation, and BIP125-style replacement by a higher fee. Its headers carry regtest proof of
//! work and its Merkle proofs are real, so the quorum's checks run on them.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use ltr_crypto::hash::{sha256, sha256d};

use crate::bip32::hash160;
use crate::btc::fees::FeeRate;
use crate::btc::proof::{MerkleProof, header_hash, header_pow_ok, merkle_branch};
use crate::btc::script::{LOCKTIME_THRESHOLD, p2wpkh_script_code, parse_htlc};
use crate::btc::sighash::bip143_all;
use crate::btc::sign::verify;
use crate::btc::source::{BitcoinSource, ScriptUtxo, TxStatus};
use crate::btc::tx::{OutPoint, Tx, TxOut};
use crate::chain::{ChainTip, median_time_past};
use crate::error::{Result, SwapError};
use crate::net::BtcNetwork;

/// How a [`SimSource`] lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lie {
    /// It tells the truth.
    None,
    /// Its tip is this many blocks behind.
    Behind(u64),
    /// It changes output values in the transactions it serves.
    AlteredValues,
    /// It hides every script's history.
    Hide,
    /// It lists this transaction for every script, on the chain's first 500 reads of a history.
    History([u8; 32]),
    /// It says every transaction is still in the mempool.
    Unconfirmed,
    /// Its Merkle proofs lead to no block.
    BadProof,
    /// It reports this median time past, whatever its headers say.
    Mtp(u64),
    /// It gives this fee estimate, whatever the chain's.
    Fee(FeeRate),
    /// It says every output was spent by this transaction.
    Outspend([u8; 32]),
    /// Its chain has other blocks than the others' at every height.
    Fork,
    /// It lists as unspent an output that only a transaction in the mempool spends, as a node that
    /// reads the unspent outputs of its blocks alone.
    MempoolSpendsUnseen,
}

struct Block {
    header: [u8; 80],
    hash: [u8; 32],
    time: u64,
    txids: Vec<[u8; 32]>,
}

struct State {
    blocks: Vec<Block>,
    txs: BTreeMap<[u8; 32], (Tx, Option<u64>)>,
    mempool: Vec<[u8; 32]>,
    outputs: BTreeMap<OutPoint, TxOut>,
    spent_by: BTreeMap<OutPoint, [u8; 32]>,
    next_time: u64,
    spacing: u64,
    fee_rate: FeeRate,
    faucet: u64,
    history_reads: u32,
    syncing: bool,
}

fn refuse<T>(why: &str) -> Result<T> {
    Err(SwapError::Refused(why.to_string()))
}

impl State {
    fn mtp_at(&self, len: usize) -> u64 {
        let start = len.saturating_sub(11);
        let times: Vec<u64> = self
            .blocks
            .get(start..len)
            .unwrap_or_default()
            .iter()
            .map(|b| b.time)
            .collect();
        median_time_past(&times).unwrap_or(0)
    }

    /// Whether a source asked for what is not before `since` shows `txid`: not if it is in a block whose
    /// median time past is before that (a node that reads block by block starts there).
    fn shown_since(&self, txid: &[u8; 32], since: u64) -> bool {
        let height = self.txs.get(txid).and_then(|(_, h)| *h);
        let len = |h: u64| usize::try_from(h).unwrap_or(usize::MAX).saturating_add(1);
        height.is_none_or(|h| self.mtp_at(len(h)) >= since)
    }

    fn tip(&self, behind: u64) -> Result<ChainTip> {
        let len = self
            .blocks
            .len()
            .saturating_sub(usize::try_from(behind).unwrap_or(usize::MAX));
        let b = len
            .checked_sub(1)
            .and_then(|i| self.blocks.get(i))
            .ok_or_else(|| SwapError::Range("no block".into()))?;
        Ok(ChainTip {
            height: u64::try_from(len.saturating_sub(1)).unwrap_or(0),
            hash: b.hash,
            time: b.time,
            mtp: self.mtp_at(len),
        })
    }

    fn mine_one(&mut self) -> Result<()> {
        let height = u64::try_from(self.blocks.len()).map_err(|_| SwapError::overflow("height"))?;
        let mtp = self.mtp_at(self.blocks.len());
        let time = self.next_time.max(mtp.saturating_add(1));
        let mut txids = vec![sha256d(&height.to_le_bytes()).to_bytes()];
        txids.extend(std::mem::take(&mut self.mempool));
        let root = merkle_root(&txids);
        let prev = self.blocks.last().map_or([0; 32], |b| b.hash);
        let time32 = u32::try_from(time).map_err(|_| SwapError::overflow("time"))?;
        let mut header = [0u8; 80];
        header[..4].copy_from_slice(&0x2000_0000u32.to_le_bytes());
        header[4..36].copy_from_slice(&prev);
        header[36..68].copy_from_slice(&root);
        header[68..72].copy_from_slice(&time32.to_le_bytes());
        header[72..76].copy_from_slice(&BtcNetwork::Regtest.pow_limit_bits().to_le_bytes());
        let mut nonce = 0u32;
        loop {
            header[76..80].copy_from_slice(&nonce.to_le_bytes());
            if header_pow_ok(&header, BtcNetwork::Regtest) {
                break;
            }
            nonce = nonce
                .checked_add(1)
                .ok_or_else(|| SwapError::overflow("nonce"))?;
        }
        for id in txids.iter().skip(1) {
            if let Some(e) = self.txs.get_mut(id) {
                e.1 = Some(height);
            }
        }
        self.blocks.push(Block {
            header,
            hash: header_hash(&header),
            time,
            txids,
        });
        self.next_time = time.saturating_add(self.spacing);
        Ok(())
    }

    fn evict(&mut self, txid: &[u8; 32]) {
        let Some((tx, None)) = self.txs.get(txid).cloned() else {
            return;
        };
        // Children first.
        for vout in 0..tx.outputs.len() {
            let op = OutPoint {
                txid: *txid,
                vout: u32::try_from(vout).unwrap_or(u32::MAX),
            };
            if let Some(child) = self.spent_by.get(&op).copied() {
                self.evict(&child);
            }
            self.outputs.remove(&op);
        }
        for i in &tx.inputs {
            self.spent_by.remove(&i.prevout);
        }
        self.mempool.retain(|m| m != txid);
        self.txs.remove(txid);
    }

    fn fee_of(&self, tx: &Tx) -> Option<u64> {
        let inputs = tx.inputs.iter().try_fold(0u64, |s, i| {
            s.checked_add(self.outputs.get(&i.prevout)?.value)
        })?;
        let outputs = tx
            .outputs
            .iter()
            .try_fold(0u64, |s, o| s.checked_add(o.value))?;
        inputs.checked_sub(outputs)
    }

    fn accept(&mut self, tx: &Tx) -> Result<[u8; 32]> {
        let txid = tx.txid();
        if self.txs.contains_key(&txid) {
            return Ok(txid);
        }
        if tx.inputs.is_empty() || tx.outputs.is_empty() {
            return refuse("empty");
        }
        let tip = self.tip(0)?;
        let non_final = tx.inputs.iter().any(|i| i.sequence != 0xFFFF_FFFF);
        if tx.lock_time != 0 && non_final {
            let ok = if tx.lock_time >= LOCKTIME_THRESHOLD {
                u64::from(tx.lock_time) < tip.mtp
            } else {
                u64::from(tx.lock_time) <= tip.height
            };
            if !ok {
                return refuse("non-final");
            }
        }
        let Some(fee) = self.fee_of(tx) else {
            return refuse("missing inputs or outputs above inputs");
        };
        // Conflicts: replace only with a higher fee.
        let mut conflicts = Vec::new();
        for i in &tx.inputs {
            if let Some(other) = self.spent_by.get(&i.prevout) {
                match self.txs.get(other) {
                    Some((_, None)) => conflicts.push(*other),
                    _ => return refuse("already spent in a block"),
                }
            }
        }
        for c in &conflicts {
            let old = self
                .txs
                .get(c)
                .and_then(|(t, _)| self.fee_of(t))
                .unwrap_or(0);
            if fee <= old {
                return refuse("insufficient fee to replace");
            }
        }
        for (index, input) in tx.inputs.iter().enumerate() {
            let prev = self
                .outputs
                .get(&input.prevout)
                .cloned()
                .ok_or_else(|| SwapError::Refused("missing input".into()))?;
            check_input(tx, index, &prev)?;
        }
        for c in conflicts {
            self.evict(&c);
        }
        for i in &tx.inputs {
            self.spent_by.insert(i.prevout, txid);
        }
        for (vout, o) in tx.outputs.iter().enumerate() {
            let vout = u32::try_from(vout).map_err(|_| SwapError::overflow("vout"))?;
            self.outputs.insert(OutPoint { txid, vout }, o.clone());
        }
        self.txs.insert(txid, (tx.clone(), None));
        self.mempool.push(txid);
        Ok(txid)
    }
}

fn check_input(tx: &Tx, index: usize, prev: &TxOut) -> Result<()> {
    let input = tx
        .inputs
        .get(index)
        .ok_or_else(|| SwapError::Range("input".into()))?;
    let w: Vec<&[u8]> = input.witness.iter().collect();
    let spk = &prev.script_pubkey;
    match (spk.first(), spk.get(1), spk.len()) {
        (Some(0x00), Some(0x14), 22) => {
            let [sig, pk] = w.as_slice() else {
                return refuse("p2wpkh witness");
            };
            let pk: [u8; 33] = (*pk)
                .try_into()
                .map_err(|_| SwapError::Refused("pk".into()))?;
            if spk.get(2..) != Some(&hash160(&pk)[..]) {
                return refuse("p2wpkh key");
            }
            let d = bip143_all(tx, index, &p2wpkh_script_code(&pk), prev.value)?;
            if !verify(&pk, &d, sig) {
                return refuse("p2wpkh signature");
            }
            Ok(())
        }
        (Some(0x00), Some(0x20), 34) => {
            let script = w
                .last()
                .ok_or_else(|| SwapError::Refused("witness".into()))?;
            if spk.get(2..) != Some(sha256(script).as_bytes().as_slice()) {
                return refuse("witness script hash");
            }
            let Some(p) = parse_htlc(script) else {
                return refuse("not an HTLC");
            };
            let d = bip143_all(tx, index, script, prev.value)?;
            match w.as_slice() {
                [sig, x, one, _] if **one == [1] => {
                    if x.len() != 32 || sha256(x).to_bytes() != p.hash_lock {
                        return refuse("hash lock");
                    }
                    if !verify(&p.claim_pk, &d, sig) {
                        return refuse("claim signature");
                    }
                    Ok(())
                }
                [sig, [], _] => {
                    if tx.lock_time < p.lock_time
                        || tx.lock_time < LOCKTIME_THRESHOLD
                        || input.sequence == 0xFFFF_FFFF
                    {
                        return refuse("CLTV");
                    }
                    if !verify(&p.refund_pk, &d, sig) {
                        return refuse("refund signature");
                    }
                    Ok(())
                }
                _ => refuse("HTLC witness"),
            }
        }
        _ => refuse("unknown script"),
    }
}

fn merkle_root(txids: &[[u8; 32]]) -> [u8; 32] {
    let mut level = txids.to_vec();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|p| {
                let (a, b) = match p {
                    [a, b] => (a, b),
                    [a] => (a, a),
                    _ => return [0; 32],
                };
                let mut cat = [0u8; 64];
                cat[..32].copy_from_slice(a);
                cat[32..].copy_from_slice(b);
                sha256d(&cat).to_bytes()
            })
            .collect();
    }
    level.first().copied().unwrap_or([0; 32])
}

/// The simulated chain.
#[derive(Clone)]
pub struct SimBitcoin {
    inner: Arc<Mutex<State>>,
}

impl SimBitcoin {
    /// A chain whose genesis block is at `start_time`, blocks 600 s apart.
    pub fn new(start_time: u64) -> Result<Self> {
        let mut s = State {
            blocks: Vec::new(),
            txs: BTreeMap::new(),
            mempool: Vec::new(),
            outputs: BTreeMap::new(),
            spent_by: BTreeMap::new(),
            next_time: start_time,
            spacing: 600,
            fee_rate: FeeRate(2_000),
            faucet: 0,
            history_reads: 0,
            syncing: false,
        };
        s.mine_one()?;
        Ok(Self {
            inner: Arc::new(Mutex::new(s)),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.inner
            .lock()
            .map_err(|_| SwapError::Range("poisoned".into()))
    }

    /// Pay `value` to `script_pubkey` from nowhere (a faucet), in the mempool.
    pub fn fund(&self, script_pubkey: &[u8], value: u64) -> Result<OutPoint> {
        let mut s = self.lock()?;
        s.faucet = s.faucet.saturating_add(1);
        let tx = Tx {
            version: 2,
            inputs: Vec::new(),
            outputs: vec![TxOut {
                value,
                script_pubkey: script_pubkey.to_vec(),
            }],
            lock_time: u32::try_from(s.faucet).unwrap_or(0),
        };
        let txid = tx.txid();
        let op = OutPoint { txid, vout: 0 };
        s.outputs.insert(
            op,
            tx.outputs
                .first()
                .cloned()
                .ok_or_else(|| SwapError::Range("out".into()))?,
        );
        s.txs.insert(txid, (tx, None));
        s.mempool.push(txid);
        Ok(op)
    }

    /// Mine `n` blocks.
    pub fn mine(&self, n: u32) -> Result<()> {
        let mut s = self.lock()?;
        for _ in 0..n {
            s.mine_one()?;
        }
        Ok(())
    }

    /// Mine without the mempool (the chain moves; nothing confirms).
    pub fn mine_empty(&self, n: u32) -> Result<()> {
        let mut s = self.lock()?;
        for _ in 0..n {
            let pool = std::mem::take(&mut s.mempool);
            s.mine_one()?;
            s.mempool = pool;
        }
        Ok(())
    }

    /// The next block's time.
    pub fn set_time(&self, t: u64) -> Result<()> {
        self.lock()?.next_time = t;
        Ok(())
    }

    /// Mine until the tip's MTP is above `t`.
    pub fn mine_until_mtp_above(&self, t: u64) -> Result<()> {
        let mut s = self.lock()?;
        if s.next_time <= t {
            s.next_time = t.saturating_add(1);
        }
        for _ in 0..64 {
            if s.tip(0)?.mtp > t {
                return Ok(());
            }
            s.mine_one()?;
        }
        refuse("MTP did not pass")
    }

    /// The fee rate sources report.
    pub fn set_fee_rate(&self, r: FeeRate) -> Result<()> {
        self.lock()?.fee_rate = r;
        Ok(())
    }

    /// Whether its sources say that they know of later blocks than they have.
    pub fn set_syncing(&self, syncing: bool) -> Result<()> {
        self.lock()?.syncing = syncing;
        Ok(())
    }

    /// How often a source was asked for a script's history.
    pub fn history_reads(&self) -> Result<u32> {
        Ok(self.lock()?.history_reads)
    }

    /// Every node forgets its mempool.
    pub fn lose_mempool(&self) -> Result<()> {
        let mut s = self.lock()?;
        for txid in s.mempool.clone() {
            s.evict(&txid);
        }
        Ok(())
    }

    /// Transactions waiting in the mempool.
    pub fn mempool(&self) -> Result<Vec<[u8; 32]>> {
        Ok(self.lock()?.mempool.clone())
    }

    /// The value of the unspent outputs paying `script_pubkey` (confirmed only).
    pub fn confirmed_balance(&self, script_pubkey: &[u8]) -> Result<u64> {
        let s = self.lock()?;
        Ok(s.outputs
            .iter()
            .filter(|(op, o)| {
                o.script_pubkey == script_pubkey
                    && !s.spent_by.contains_key(op)
                    && s.txs.get(&op.txid).is_some_and(|(_, h)| h.is_some())
            })
            .map(|(_, o)| o.value)
            .fold(0u64, u64::saturating_add))
    }

    /// A source on this chain.
    pub fn source(&self, name: &str) -> SimSource {
        self.lying_source(name, Lie::None)
    }

    /// A source that lies as `lie` says.
    pub fn lying_source(&self, name: &str, lie: Lie) -> SimSource {
        SimSource {
            chain: self.clone(),
            name: name.to_string(),
            lie,
        }
    }
}

/// One source on a [`SimBitcoin`].
pub struct SimSource {
    chain: SimBitcoin,
    name: String,
    lie: Lie,
}

impl BitcoinSource for SimSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn tip(&self) -> Result<ChainTip> {
        let behind = if let Lie::Behind(n) = self.lie { n } else { 0 };
        let tip = self.chain.lock()?.tip(behind)?;
        Ok(match self.lie {
            Lie::Mtp(mtp) => ChainTip { mtp, ..tip },
            _ => tip,
        })
    }

    fn at_tip(&self) -> Result<bool> {
        Ok(!self.chain.lock()?.syncing)
    }

    fn block_hash(&self, height: u64) -> Result<[u8; 32]> {
        if self.lie == Lie::Fork {
            return Ok([0xF0; 32]);
        }
        let s = self.chain.lock()?;
        let i = usize::try_from(height).map_err(|_| SwapError::overflow("height"))?;
        s.blocks
            .get(i)
            .map(|b| b.hash)
            .ok_or_else(|| SwapError::Range("height".into()))
    }

    fn header(&self, hash: &[u8; 32]) -> Result<[u8; 80]> {
        let s = self.chain.lock()?;
        s.blocks
            .iter()
            .find(|b| &b.hash == hash)
            .map(|b| b.header)
            .ok_or_else(|| SwapError::Range("block".into()))
    }

    fn tx(&self, txid: &[u8; 32]) -> Result<Option<Tx>> {
        let s = self.chain.lock()?;
        Ok(s.txs.get(txid).map(|(t, _)| {
            let mut t = t.clone();
            if self.lie == Lie::AlteredValues {
                for o in &mut t.outputs {
                    o.value = o.value.saturating_add(1);
                }
            }
            t
        }))
    }

    fn tx_status(&self, txid: &[u8; 32]) -> Result<Option<TxStatus>> {
        let s = self.chain.lock()?;
        let hidden = self.lie == Lie::Unconfirmed;
        Ok(s.txs
            .get(txid)
            .map(|(_, h)| h.filter(|_| !hidden))
            .map(|h| TxStatus {
                confirmed: h.is_some(),
                block_height: h,
                block_hash: h
                    .and_then(|h| usize::try_from(h).ok())
                    .and_then(|i| s.blocks.get(i))
                    .map(|b| b.hash),
            }))
    }

    fn merkle_proof(&self, txid: &[u8; 32]) -> Result<Option<MerkleProof>> {
        let s = self.chain.lock()?;
        let Some((_, Some(h))) = s.txs.get(txid) else {
            return Ok(None);
        };
        let Some(b) = usize::try_from(*h).ok().and_then(|i| s.blocks.get(i)) else {
            return Ok(None);
        };
        let Some(pos) = b.txids.iter().position(|t| t == txid) else {
            return Ok(None);
        };
        Ok(merkle_branch(&b.txids, pos).map(|mut merkle| {
            if self.lie == Lie::BadProof {
                merkle.push([0xEE; 32]);
            }
            MerkleProof {
                block_height: *h,
                pos: u32::try_from(pos).unwrap_or(u32::MAX),
                merkle,
            }
        }))
    }

    fn script_utxos(&self, script_pubkey: &[u8], since: u64) -> Result<Vec<ScriptUtxo>> {
        let s = self.chain.lock()?;
        if self.lie == Lie::Hide {
            return Ok(Vec::new());
        }
        Ok(s.outputs
            .iter()
            .filter(|(op, o)| {
                let spent = s.spent_by.get(op).is_some_and(|by| {
                    self.lie != Lie::MempoolSpendsUnseen
                        || s.txs.get(by).is_some_and(|(_, h)| h.is_some())
                });
                o.script_pubkey == script_pubkey && !spent && s.shown_since(&op.txid, since)
            })
            .map(|(op, o)| ScriptUtxo {
                outpoint: *op,
                value: o.value,
                height: s.txs.get(&op.txid).and_then(|(_, h)| *h),
            })
            .collect())
    }

    fn script_history(&self, script_pubkey: &[u8], since: u64) -> Result<Vec<[u8; 32]>> {
        let mut s = self.chain.lock()?;
        s.history_reads = s.history_reads.saturating_add(1);
        match self.lie {
            Lie::Hide => return Ok(Vec::new()),
            Lie::History(txid) if s.history_reads < 500 => return Ok(vec![txid]),
            _ => {}
        }
        let mut out = Vec::new();
        for (txid, (tx, _)) in &s.txs {
            let pays = tx.outputs.iter().any(|o| o.script_pubkey == script_pubkey);
            let spends = tx.inputs.iter().any(|i| {
                s.outputs
                    .get(&i.prevout)
                    .is_some_and(|o| o.script_pubkey == script_pubkey)
            });
            if (pays || spends) && s.shown_since(txid, since) {
                out.push(*txid);
            }
        }
        Ok(out)
    }

    fn outspend(&self, outpoint: &OutPoint) -> Result<Option<[u8; 32]>> {
        if let Lie::Outspend(txid) = self.lie {
            return Ok(Some(txid));
        }
        Ok(self.chain.lock()?.spent_by.get(outpoint).copied())
    }

    fn broadcast(&self, tx: &Tx) -> Result<[u8; 32]> {
        self.chain.lock()?.accept(tx)
    }

    fn fee_estimate(&self, _target_blocks: u16) -> Result<FeeRate> {
        if let Lie::Fee(rate) = self.lie {
            return Ok(rate);
        }
        Ok(self.chain.lock()?.fee_rate)
    }
}
