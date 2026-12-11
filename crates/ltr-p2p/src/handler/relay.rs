//! Transaction relay by wtxid ([P2P-7]) and serving `getdata`.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use ltr_mempool::MempoolError;
use ltr_primitives::{BlockHash, Transaction, Txid, Wtxid};

use super::{Handler, Request};
use crate::cmpct::CompactBlock;
use crate::io::PeerId;
use crate::wire::{Inv, InvKind, MAX_INV, Message};

impl Handler {
    /// A transaction entered the mempool: queue its announcement and retry orphans that
    /// spend it.
    pub(super) fn on_tx_added(&mut self, txid: Txid, wtxid: Wtxid) {
        self.txs_requested.remove(&wtxid.0);
        self.txs_requested.remove(&txid.0);
        for p in self.peers.values_mut() {
            if p.handshake_done && p.relay && p.kind.relays() && p.known_txs.insert(wtxid.0) {
                p.tx_queue.push(wtxid.0);
            }
        }
        for (tx, from) in self.orphans.take_children(&txid) {
            self.accept_tx(from, (*tx).clone());
        }
    }

    /// Announce this node's own transactions that no peer has fetched or announced yet to every
    /// transaction-relaying peer again ([P2P-24]): one announcement lost to a peer that
    /// disconnected, or made while there were no peers, does not strand a payment.
    pub(super) fn rebroadcast_own(&mut self) {
        let own = self.node.unbroadcast();
        if own.is_empty() {
            return;
        }
        for p in self.peers.values_mut() {
            if !(p.handshake_done && p.relay && p.kind.relays()) {
                continue;
            }
            for w in &own {
                p.known_txs.insert(w.0);
                if !p.tx_queue.contains(&w.0) {
                    p.tx_queue.push(w.0);
                }
            }
        }
    }

    /// Before a reorganisation's transactions return to the mempool, forget which peers had
    /// them, so they are announced again ([P2P-7]).
    pub(super) fn forget_known_txs(&mut self) {
        for p in self.peers.values_mut() {
            p.known_txs.clear();
        }
    }

    /// Send queued announcements, in batches ([P2P-7]).
    pub(super) fn flush_tx_announcements(&mut self) {
        for p in self.peers.values_mut() {
            if p.tx_queue.is_empty() || p.disconnect.is_some() {
                continue;
            }
            let queue = std::mem::take(&mut p.tx_queue);
            for chunk in queue.chunks(MAX_INV) {
                let inv = chunk
                    .iter()
                    .map(|h| Inv {
                        kind: InvKind::Tx,
                        hash: *h,
                    })
                    .collect();
                p.send(&Message::Inv(inv));
            }
        }
    }

    pub(super) fn on_inv(&mut self, id: PeerId, inv: &[Inv]) {
        let now = Instant::now();
        let mut want = Vec::new();
        let mut unknown_block = false;
        // Read before the state lock below: it takes that lock itself.
        let ibd = self.node.is_initial_block_download();
        {
            let st = self.node.state();
            let Some(p) = self.peers.get_mut(&id) else {
                return;
            };
            // [P2P-24]: a node still downloading the chain cannot take a transaction (its inputs
            // are missing or not mature yet), and a peer that is asked for one counts it as
            // delivered and stops announcing it. So it asks for none while it is in its initial
            // download, or below the height this peer said it had when it connected. A header
            // ahead of the tip alone does not count: that is every block's few seconds of
            // download, and transactions announced then would be lost.
            let behind = ibd
                || p.version
                    .as_ref()
                    .is_some_and(|v| v.start_height > st.chain.height());
            for i in inv {
                match i.kind {
                    // [P2P-18] step 2: we asked for no transactions on this connection.
                    InvKind::Tx if !p.kind.relays() => {
                        p.drop_with("transaction announced on a block-relay-only connection");
                        return;
                    }
                    InvKind::Tx => {
                        // [P2P-11]: announcements over the rate are ignored.
                        if !p.inv_bucket.take(now) {
                            continue;
                        }
                        p.known_txs.insert(i.hash);
                        if behind {
                            continue;
                        }
                        let wtxid = Wtxid(i.hash);
                        // [P2P-24]: a peer that announces it already has it.
                        self.node.broadcast_done(&wtxid);
                        if self.recent_rejects.contains(&i.hash)
                            || self.txs_requested.contains_key(&i.hash)
                            || self.orphans.contains_wtxid(&wtxid)
                            || st.mempool.get_by_wtxid(&wtxid).is_some()
                        {
                            continue;
                        }
                        want.push(*i);
                    }
                    InvKind::Block => {
                        if st.chain.entry(&BlockHash(i.hash)).is_none() {
                            unknown_block = true;
                        }
                    }
                    InvKind::TxByTxid | InvKind::CompactBlock => {} // only meaningful in getdata
                }
            }
        }
        if !want.is_empty() {
            for i in &want {
                self.txs_requested.insert(
                    i.hash,
                    Request {
                        peer: id,
                        since: now,
                    },
                );
            }
            if let Some(p) = self.peers.get_mut(&id) {
                p.send(&Message::GetData(want));
            }
        }
        if unknown_block {
            self.start_headers_sync(id);
        }
    }

    pub(super) fn on_getdata(&mut self, id: PeerId, inv: Vec<Inv>) {
        if let Some(p) = self.peers.get_mut(&id) {
            p.pending_getdata.extend(inv);
        }
        self.serve_pending_getdata();
    }

    pub(super) fn on_notfound(&mut self, id: PeerId, inv: &[Inv]) {
        for i in inv {
            match i.kind {
                InvKind::Block | InvKind::CompactBlock => {
                    self.block_not_found(id, BlockHash(i.hash));
                }
                InvKind::Tx | InvKind::TxByTxid => {
                    if self
                        .txs_requested
                        .get(&i.hash)
                        .is_some_and(|r| r.peer == id)
                    {
                        self.txs_requested.remove(&i.hash);
                    }
                }
            }
        }
    }

    /// Answer queued `getdata` while each peer's send queue is below 8 MiB ([P2P-11]).
    pub(super) fn serve_pending_getdata(&mut self) {
        if self.peers.values().all(|p| p.pending_getdata.is_empty()) {
            return;
        }
        let serve_limit = self.config.serve_send_queue;
        let st = self.node.state();
        let rng = &mut self.rng;
        let mut fetched = Vec::new();
        for p in self.peers.values_mut() {
            let mut missing = Vec::new();
            while p.disconnect.is_none() && p.io.send_queued() < serve_limit {
                let Some(i) = p.pending_getdata.pop_front() else {
                    break;
                };
                let msg = match i.kind {
                    InvKind::Block | InvKind::CompactBlock => {
                        match st.chain.read_block(&BlockHash(i.hash)) {
                            // [P2P-17]: compact only to a peer that sent `sendcmpct`.
                            Ok(Some(b)) if i.kind == InvKind::CompactBlock && p.cmpct.is_some() => {
                                Some(Message::CmpctBlock(Box::new(CompactBlock::from_block(
                                    &b,
                                    rng.next_u64(),
                                ))))
                            }
                            Ok(Some(b)) => Some(Message::Block(Box::new(b))),
                            Ok(None) => None,
                            Err(e) => {
                                tracing::error!(error = %e, "cannot read block to serve");
                                None
                            }
                        }
                    }
                    InvKind::Tx => st.mempool.get_by_wtxid(&Wtxid(i.hash)).map(|e| {
                        fetched.push(e.wtxid);
                        Message::Tx(Box::new((*e.tx).clone()))
                    }),
                    InvKind::TxByTxid => st.mempool.get(&Txid(i.hash)).map(|e| {
                        fetched.push(e.wtxid);
                        Message::Tx(Box::new((*e.tx).clone()))
                    }),
                };
                match msg {
                    Some(m) => p.send(&m),
                    None => missing.push(i),
                }
            }
            for chunk in missing.chunks(MAX_INV) {
                p.send(&Message::NotFound(chunk.to_vec()));
            }
            p.release_held_recv();
        }
        drop(st);
        // [P2P-24]: a peer that fetched it has it.
        for w in &fetched {
            self.node.broadcast_done(w);
        }
    }

    pub(super) fn on_tx(&mut self, id: PeerId, tx: Transaction) {
        let wtxid = tx.wtxid();
        if let Some(p) = self.peers.get_mut(&id) {
            // [P2P-18] step 2: we asked for no transactions on this connection.
            if !p.kind.relays() {
                p.drop_with("transaction on a block-relay-only connection");
                return;
            }
            p.known_txs.insert(wtxid.0);
        }
        self.txs_requested.remove(&wtxid.0);
        self.txs_requested.remove(&tx.txid().0);
        if self.recent_rejects.contains(&wtxid.0) {
            return;
        }
        self.accept_tx(id, tx);
    }

    /// Offer `tx` (from `from`) to the mempool. Accepted transactions are announced when the
    /// node reports them ([`Self::on_tx_added`]).
    fn accept_tx(&mut self, from: PeerId, tx: Transaction) {
        let wtxid = tx.wtxid();
        let txid = tx.txid();
        let kept = tx.clone();
        match self.node.submit_tx(tx) {
            Ok(_) => {
                // [P2P-29]: a peer that brings new transactions is protected from eviction.
                if let Some(p) = self.peers.get_mut(&from) {
                    p.last_tx = Some(Instant::now());
                }
            }
            Err(MempoolError::AlreadyInMempool | MempoolError::AlreadyConfirmed) => {}
            Err(MempoolError::MissingInputs(ops)) => {
                let parents: BTreeSet<Txid> = ops.iter().map(|o| o.txid).collect();
                if parents.iter().any(|t| self.recent_rejects.contains(&t.0)) {
                    self.recent_rejects.insert(wtxid.0);
                    return;
                }
                if !self.orphans.add(Arc::new(kept), from, Instant::now()) {
                    return;
                }
                // Ask the sender for the parents, by txid.
                let now = Instant::now();
                let mut want = Vec::new();
                for t in parents {
                    if !self.txs_requested.contains_key(&t.0) && !self.orphans.contains(&t) {
                        self.txs_requested.insert(
                            t.0,
                            Request {
                                peer: from,
                                since: now,
                            },
                        );
                        want.push(Inv {
                            kind: InvKind::TxByTxid,
                            hash: t.0,
                        });
                    }
                }
                if !want.is_empty()
                    && let Some(p) = self.peers.get_mut(&from)
                {
                    p.send(&Message::GetData(want));
                }
            }
            Err(MempoolError::Consensus(e)) => {
                self.recent_rejects.insert(wtxid.0);
                // By txid too, so orphans spending it are dropped ([P2P-7]); not when the witness
                // failed, because another witness may make the same txid valid.
                if !e.is_witness_failure() {
                    self.recent_rejects.insert(txid.0);
                }
                if e.depends_on_tip() {
                    tracing::debug!(peer = from, %wtxid, error = %e, "transaction not valid yet");
                } else {
                    self.misbehave(from, 10, &format!("invalid transaction: {e}"));
                }
            }
            Err(e @ MempoolError::Policy { .. }) => {
                tracing::debug!(peer = from, %wtxid, error = %e, "transaction not accepted");
                self.recent_rejects.insert(wtxid.0);
            }
            Err(MempoolError::Chain(e)) => {
                tracing::error!(error = %e, "mempool could not read the chain");
            }
        }
    }
}
