//! Compact block relay ([P2P-17], ADR 0012): negotiating it, announcing and serving compact
//! blocks, and rebuilding them from the mempool.

use std::sync::Arc;
use std::time::Instant;

use ltr_primitives::{Block, BlockHash, Transaction, Wtxid};

use super::Handler;
use super::sync::HeaderPath;
use crate::cmpct::{BlockTxn, CMPCT_VERSION, CompactBlock, GetBlockTxn, PartialBlock, roots_match};
use crate::io::PeerId;
use crate::peer::ConnKind;
use crate::wire::{CMPCT_PROTOCOL_VERSION, Inv, InvKind, Message};

/// Most outbound peers asked to push new blocks as compact blocks at once ([P2P-17] step 3).
pub(crate) const MAX_HIGH_BANDWIDTH: usize = 3;
/// Most compact blocks waiting for `blocktxn` ([P2P-17] step 5).
pub(crate) const MAX_PARTIAL_BLOCKS: usize = 3;
/// `getblocktxn` is served only for blocks this close to the tip ([P2P-17] step 5).
pub(crate) const MAX_BLOCKTXN_DEPTH: u32 = 10;

impl Handler {
    /// After the handshake: offer compact blocks to a peer that speaks them, and ask up to
    /// [`MAX_HIGH_BANDWIDTH`] outbound peers to push them.
    pub(super) fn negotiate_cmpct(&mut self, id: PeerId) {
        let high = self
            .peers
            .values()
            .filter(|p| p.asked_high_bandwidth)
            .count()
            < MAX_HIGH_BANDWIDTH;
        let Some(p) = self.peers.get_mut(&id) else {
            return;
        };
        if p.version
            .as_ref()
            .is_none_or(|v| v.protocol < CMPCT_PROTOCOL_VERSION)
        {
            return;
        }
        let high_bandwidth = high && p.kind != ConnKind::Inbound;
        p.asked_high_bandwidth = high_bandwidth;
        p.send(&Message::SendCmpct {
            high_bandwidth,
            version: CMPCT_VERSION,
        });
    }

    pub(super) fn on_sendcmpct(&mut self, id: PeerId, high_bandwidth: bool, version: u64) {
        if version != CMPCT_VERSION {
            return; // a version we don't speak: the peer gets headers and full blocks
        }
        if let Some(p) = self.peers.get_mut(&id) {
            p.cmpct = Some(high_bandwidth);
        }
    }

    /// The compact form of `block`, with a fresh nonce.
    pub(super) fn compact(&mut self, block: &Block) -> CompactBlock {
        CompactBlock::from_block(block, self.rng.next_u64())
    }

    pub(super) fn on_cmpctblock(&mut self, id: PeerId, cb: &CompactBlock) {
        let hash = cb.hash();
        let (known, parent_known, extends_tip) = {
            let st = self.node.state();
            (
                st.chain
                    .entry(&hash)
                    .is_some_and(ltr_chain::BlockEntry::has_data),
                st.chain.entry(&cb.header.prev_hash).is_some(),
                st.chain.tip().hash == cb.header.prev_hash,
            )
        };
        if known {
            // (It may have come over RPC, from this node's own miner.)
            self.no_longer_wanted(&hash);
            return;
        }
        if !parent_known {
            self.start_headers_sync(id);
            return;
        }
        // [P2P-30]: its header's proof of work comes out of the peer's budget (the reserved lane
        // when it extends this node's chain); without budget the block is fetched later.
        if !self.charge_pow(id, std::slice::from_ref(&cb.header)) {
            return;
        }
        // The header first, as for `headers` ([P2P-4]): checked, and on a low-work chain
        // pre-synced instead of stored ([P2P-19]).
        match self.start_presync(id, std::slice::from_ref(&cb.header), false) {
            Ok(HeaderPath::Presync) => return,
            Ok(HeaderPath::Store(_)) => {}
            Err(e) => {
                self.on_chain_error(id, &e, false);
                return;
            }
        }
        if !self.charge_rest(id, std::slice::from_ref(&cb.header)) {
            return;
        }
        match self.node.submit_headers(std::slice::from_ref(&cb.header)) {
            Ok(_) => self.note_peer_has(id, hash),
            Err(e) => {
                self.on_chain_error(id, &e, false);
                return;
            }
        }
        let requested_here = self.blocks_in_flight.get(&hash) == Some(&id);
        if let Some((owner, _)) = self.partial_blocks.get(&hash) {
            // Already being rebuilt. From another peer, this one's compact block may still
            // complete it: a bogus compact block from the first must not hold it up ([P2P-17]).
            if *owner != id && extends_tip {
                let partial = self.partial_from(cb);
                if partial.missing().is_empty() {
                    self.finish_compact(id, partial);
                }
            }
            return;
        }
        // Only a block on the tip can be rebuilt from the mempool; others download in full.
        if !extends_tip {
            if requested_here {
                self.fetch_full(id, hash);
            } else {
                self.schedule_downloads();
            }
            return;
        }
        let partial = self.partial_from(cb);
        let missing = partial.missing();
        if missing.is_empty() {
            self.finish_compact(id, partial);
            return;
        }
        if self.blocks_in_flight.get(&hash).is_some_and(|p| *p != id) {
            return; // another peer is already sending it in full
        }
        if self.partial_blocks.len() >= MAX_PARTIAL_BLOCKS {
            self.fetch_full(id, hash);
            return;
        }
        self.mark_in_flight(id, hash);
        self.partial_blocks.insert(hash, (id, partial));
        tracing::debug!(peer = id, block = %hash, missing = missing.len(), "compact block: fetching missing transactions");
        if let Some(p) = self.peers.get_mut(&id) {
            p.asked_blocktxn(hash);
            p.send(&Message::GetBlockTxn(GetBlockTxn {
                block: hash,
                indexes: missing,
            }));
        }
    }

    /// The block of `cb`, filled as far as the mempool and the orphans allow.
    fn partial_from(&self, cb: &CompactBlock) -> PartialBlock {
        let st = self.node.state();
        let candidates: Vec<(Wtxid, Arc<Transaction>)> = st
            .mempool
            .entries()
            .into_iter()
            .map(|e| (e.wtxid, Arc::clone(&e.tx)))
            .chain(self.orphans.transactions())
            .collect();
        PartialBlock::new(cb, candidates)
    }

    pub(super) fn on_blocktxn(&mut self, id: PeerId, resp: BlockTxn) {
        // [P2P-10]: only an answer to our `getblocktxn` is welcome; a late one is ignored.
        let asked = self
            .peers
            .get_mut(&id)
            .is_some_and(|p| p.answered_blocktxn(&resp.block));
        if !asked {
            self.misbehave(id, 20, "unrequested blocktxn");
            return;
        }
        let Some((from, mut partial)) = self.partial_blocks.remove(&resp.block) else {
            return; // already done, or given up on: ignored
        };
        if from != id {
            self.partial_blocks.insert(resp.block, (from, partial));
            return;
        }
        if !partial.fill(resp.txs) {
            self.misbehave(id, 100, "blocktxn with the wrong number of transactions");
            return;
        }
        self.finish_compact(id, partial);
    }

    /// A rebuilt block: submit it, or fetch it in full if a short-id collision gave the wrong
    /// transactions (not the peer's fault, [P2P-17] step 4).
    fn finish_compact(&mut self, id: PeerId, partial: PartialBlock) {
        let hash = partial.hash();
        match partial.into_block() {
            Some(block) if roots_match(&block) => self.on_block(id, &block),
            _ => {
                tracing::debug!(peer = id, block = %hash, "compact block did not rebuild: fetching it in full");
                self.fetch_full(id, hash);
            }
        }
    }

    /// Ask `id` for `hash` in full, keeping it in flight from that peer.
    fn fetch_full(&mut self, id: PeerId, hash: BlockHash) {
        self.mark_in_flight(id, hash);
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&Message::GetData(vec![Inv {
                kind: InvKind::Block,
                hash: hash.0,
            }]));
        }
    }

    pub(super) fn on_getblocktxn(&mut self, id: PeerId, req: &GetBlockTxn) {
        let (block, recent) = {
            let st = self.node.state();
            let tip = st.chain.tip();
            let recent = st.chain.entry(&req.block).is_some_and(|e| {
                e.height.saturating_add(MAX_BLOCKTXN_DEPTH) >= tip.height
                    && st.chain.is_ancestor(&req.block, &tip.hash)
            });
            (st.chain.read_block(&req.block).ok().flatten(), recent)
        };
        // [P2P-17] step 4: an older block goes back whole. The asker gets what it needs, and a
        // peer cannot make cheap requests for many expensive disk reads.
        if let Some(block) = block.as_ref().filter(|_| !recent) {
            if let Some(p) = self.peers.get_mut(&id) {
                p.send(&Message::Block(Box::new(block.clone())));
            }
            return;
        }
        let Some(block) = block else {
            if let Some(p) = self.peers.get_mut(&id) {
                p.send(&Message::NotFound(vec![Inv {
                    kind: InvKind::Block,
                    hash: req.block.0,
                }]));
            }
            return;
        };
        let txs: Option<Vec<Transaction>> = req
            .indexes
            .iter()
            .map(|i| block.txs.get(*i as usize).cloned())
            .collect();
        let Some(txs) = txs else {
            self.misbehave(id, 100, "getblocktxn index past the end of the block");
            return;
        };
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&Message::BlockTxn(Box::new(BlockTxn {
                block: req.block,
                txs,
            })));
        }
    }

    /// Record that `hash` is being fetched from `id`, so its timeout applies ([P2P-5]) and no
    /// other peer is asked for it meanwhile.
    fn mark_in_flight(&mut self, id: PeerId, hash: BlockHash) {
        if let Some(p) = self.peers.get_mut(&id) {
            p.blocks_in_flight.entry(hash).or_insert_with(Instant::now);
            self.blocks_in_flight.insert(hash, id);
        }
    }

    /// Stop rebuilding `hash`: it arrived, or its peer could not serve it.
    pub(super) fn forget_partial(&mut self, hash: &BlockHash) {
        self.partial_blocks.remove(hash);
    }

    /// Forget the compact blocks a departed peer was completing.
    pub(super) fn forget_partials_of(&mut self, id: PeerId) {
        self.partial_blocks.retain(|_, (p, _)| *p != id);
    }
}
