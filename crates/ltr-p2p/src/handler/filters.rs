//! Serving compact block filters ([P2P-20]) to light clients.

use std::time::Instant;

use ltr_crypto::Hash256;
use ltr_primitives::BlockHash;
use ltr_primitives::filter::{BASIC, filter_hash};

use ltr_node::blockfilterindex::BlockFilterIndex;

use super::Handler;
use crate::io::PeerId;
use crate::wire::{CFCHECKPT_INTERVAL, FilterRange, MAX_CFHEADERS, MAX_CFILTERS, Message};

/// What a request asks of the index.
enum Answer {
    /// Serve it.
    Serve,
    /// Ignore it: `stop` is unknown, off the active chain, or not indexed yet.
    Ignore,
}

impl Handler {
    /// Check a filter request ([P2P-20] 4): disconnect for requests this node does not serve or that
    /// are malformed; otherwise the height of `stop`, if it can be answered.
    fn filter_request(&mut self, id: PeerId, filter_type: u8, stop: &BlockHash) -> Option<u32> {
        let serves = self.node.blockfilterindex().is_some();
        if !serves || filter_type != BASIC {
            if let Some(p) = self.peers.get_mut(&id) {
                p.drop_with("a filter request this node does not serve");
            }
            return None;
        }
        let indexed = self
            .node
            .blockfilterindex()
            .and_then(BlockFilterIndex::best)
            .map(|(_, h)| h);
        let st = self.node.state();
        let entry = st.chain.entry(stop)?;
        let answer = if st.chain.is_active(stop) && indexed.is_some_and(|h| h >= entry.height) {
            Answer::Serve
        } else {
            Answer::Ignore
        };
        match answer {
            Answer::Serve => Some(entry.height),
            Answer::Ignore => None,
        }
    }

    /// The active-chain hashes from `start` to `stop_height`, if the range is well formed and no
    /// longer than `max`; otherwise the peer is disconnected.
    fn filter_range(
        &mut self,
        id: PeerId,
        range: &FilterRange,
        max: u32,
    ) -> Option<Vec<BlockHash>> {
        let stop_height = self.filter_request(id, range.filter_type, &range.stop)?;
        if range.start > stop_height || stop_height - range.start >= max {
            if let Some(p) = self.peers.get_mut(&id) {
                p.drop_with("a malformed filter range");
            }
            return None;
        }
        let st = self.node.state();
        (range.start..=stop_height)
            .map(|h| st.chain.block_hash(h))
            .collect()
    }

    /// The filters are queued and sent like `getdata` answers: only while the peer's send queue
    /// is below the serve limit, so a light client asking for many at once waits for them
    /// instead of overflowing its queue ([P2P-11]).
    pub(super) fn on_getcfilters(&mut self, id: PeerId, range: &FilterRange) {
        let Some(hashes) = self.filter_range(id, range, MAX_CFILTERS) else {
            return;
        };
        if let Some(p) = self.peers.get_mut(&id) {
            p.pending_cfilters.extend(hashes);
        }
        self.serve_pending_cfilters();
    }

    /// Send queued filters while each peer's send queue is below the serve limit ([P2P-11]).
    pub(super) fn serve_pending_cfilters(&mut self) {
        if self.peers.values().all(|p| p.pending_cfilters.is_empty()) {
            return;
        }
        let serve_limit = self.config.serve_send_queue;
        let Some(index) = self.node.blockfilterindex() else {
            for p in self.peers.values_mut() {
                p.pending_cfilters.clear();
                p.release_held_recv();
            }
            return;
        };
        for p in self.peers.values_mut() {
            while p.disconnect.is_none() && p.io.send_queued() < serve_limit {
                let Some(block) = p.pending_cfilters.pop_front() else {
                    break;
                };
                match index.get(&block) {
                    Ok(Some(f)) => p.send(&Message::CFilter {
                        filter_type: BASIC,
                        block,
                        filter: f.filter,
                    }),
                    Ok(None) => p.pending_cfilters.clear(),
                    Err(e) => {
                        tracing::warn!(error = %e, "reading a block filter");
                        p.pending_cfilters.clear();
                    }
                }
            }
            p.release_held_recv();
        }
    }

    /// Charge peer `id` for `blocks` read from the filter index ([P2P-20]): past its rate, its next
    /// messages wait until they are paid for. The request itself is answered.
    fn charge_filter_reads(&mut self, id: PeerId, blocks: usize) {
        if let Some(p) = self.peers.get_mut(&id) {
            let blocks = u64::try_from(blocks).unwrap_or(u64::MAX);
            p.filter_reads.charge(blocks, Instant::now());
        }
    }

    pub(super) fn on_getcfheaders(&mut self, id: PeerId, range: &FilterRange) {
        let Some(hashes) = self.filter_range(id, range, MAX_CFHEADERS) else {
            return;
        };
        self.charge_filter_reads(id, hashes.len());
        let previous_block = range
            .start
            .checked_sub(1)
            .and_then(|h| self.node.state().chain.block_hash(h));
        let Some(index) = self.node.blockfilterindex() else {
            return;
        };
        let read = |b: &BlockHash| index.get(b).ok().flatten();
        let previous = match previous_block {
            None => Hash256::ZERO,
            Some(b) => match read(&b) {
                Some(f) => f.header,
                None => return,
            },
        };
        let mut filter_hashes = Vec::with_capacity(hashes.len());
        for b in &hashes {
            let Some(f) = read(b) else { return };
            filter_hashes.push(filter_hash(&f.filter));
        }
        let msg = Message::CFHeaders {
            filter_type: BASIC,
            stop: range.stop,
            previous,
            hashes: filter_hashes,
        };
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&msg);
        }
    }

    pub(super) fn on_getcfcheckpt(&mut self, id: PeerId, filter_type: u8, stop: BlockHash) {
        let Some(stop_height) = self.filter_request(id, filter_type, &stop) else {
            return;
        };
        let blocks: Option<Vec<BlockHash>> = {
            let st = self.node.state();
            (1..=stop_height / CFCHECKPT_INTERVAL)
                .map(|k| st.chain.block_hash(k * CFCHECKPT_INTERVAL))
                .collect()
        };
        let Some(blocks) = blocks else { return };
        self.charge_filter_reads(id, blocks.len());
        let Some(index) = self.node.blockfilterindex() else {
            return;
        };
        let mut headers = Vec::with_capacity(blocks.len());
        for b in &blocks {
            let Ok(Some(f)) = index.get(b) else { return };
            headers.push(f.header);
        }
        if let Some(p) = self.peers.get_mut(&id) {
            p.send(&Message::CFCheckpt {
                filter_type: BASIC,
                stop,
                headers,
            });
        }
    }
}
